//! The draw census (`--draw-census`): what the game asks Direct3D to draw,
//! frame by frame, with which shaders, before the renderer can draw any of
//! it.
//!
//! The draw entry points are hooked and always pass through to D3D, which
//! still writes its commands for the command processor. With the census on,
//! each call is recorded, and every frame (ended by `VdSwap`) is summarised
//! as groups of draws with the same kind, primitive type and shaders. A
//! frame is printed in full when its groups differ from the last one
//! printed; frames like it are counted and summed up when the picture
//! changes, or every few seconds.
//!
//! The draws are recorded by the hooks in [`super::draws`].

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use super::device;
use super::shaders::{ShaderSet, Stage};
use crate::kernel;

/// How often an unchanging picture is reported.
const QUIET_REPORT: Duration = Duration::from_secs(5);

/// After how long without a frame the census says the game stopped
/// swapping (once, until frames come again).
const STALL: Duration = Duration::from_secs(2);

static ENABLED: AtomicBool = AtomicBool::new(false);

pub fn enable() {
    ENABLED.store(true, Ordering::Relaxed);
    // Frames that stop coming would otherwise go unreported: everything
    // else is printed from VdSwap.
    std::thread::Builder::new()
        .name("draw census".to_owned())
        .spawn(watch_for_stalls)
        .expect("starting the draw census's watchdog thread");
}

fn watch_for_stalls() {
    loop {
        std::thread::sleep(STALL / 2);
        let mut state = STATE.lock().unwrap();
        let Some(last) = state.last_frame else {
            continue;
        };
        if state.stall_reported || last.elapsed() < STALL {
            continue;
        }
        if let Some(quiet) = state.quiet.take() {
            report_quiet(&quiet);
        }
        let frame = state.current.draws();
        eprintln!(
            "census: no frame for {:.1} s after frame {} ({frame} draws since)",
            last.elapsed().as_secs_f64(),
            state.frame
        );
        state.stall_reported = true;
    }
}

fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Indexed,
    Vertices,
    BeginVertices,
    BeginIndexedVertices,
}

impl Kind {
    fn describe(self) -> &'static str {
        match self {
            Kind::Indexed => "indexed",
            Kind::Vertices => "auto-indexed",
            Kind::BeginVertices => "immediate",
            Kind::BeginIndexedVertices => "immediate indexed",
        }
    }

    /// What its count counts.
    fn unit(self) -> &'static str {
        match self {
            Kind::Indexed | Kind::BeginIndexedVertices => "indices",
            Kind::Vertices | Kind::BeginVertices => "vertices",
        }
    }
}

/// Draws that look alike.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Group {
    kind: Kind,
    primitive: u32,
    vertex_shader: ShaderSet,
    pixel_shader: ShaderSet,
}

#[derive(Clone, Copy, Default)]
struct Totals {
    draws: u64,
    /// Vertices or indices, as the kind counts.
    elements: u64,
}

#[derive(Default)]
struct Frame {
    /// In the order first drawn.
    groups: Vec<(Group, Totals)>,
    index: HashMap<Group, usize>,
    clears: u64,
}

impl Frame {
    fn draws(&self) -> u64 {
        self.groups.iter().map(|(_, t)| t.draws).sum()
    }

    fn signature(&self) -> Vec<Group> {
        self.groups.iter().map(|(g, _)| *g).collect()
    }
}

/// Frames like the last one printed, not printed themselves.
struct Quiet {
    first: u64,
    last: u64,
    draws: u64,
    since: Instant,
}

#[derive(Default)]
struct State {
    /// Frames ended so far; the one being recorded is `frame + 1`.
    frame: u64,
    current: Frame,
    printed: Option<Vec<Group>>,
    quiet: Option<Quiet>,
    /// When the last frame ended, and whether a stall since was reported.
    last_frame: Option<Instant>,
    stall_reported: bool,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(Mutex::default);

/// Records a draw on `device`: `elements` vertices or indices, as `kind`
/// counts them.
pub fn record(device: u32, kind: Kind, primitive: u32, elements: u32) {
    if !enabled() {
        return;
    }
    let memory = &kernel::get().memory;
    let group = Group {
        kind,
        primitive,
        vertex_shader: ShaderSet::of(
            memory.load_u32(device + device::VERTEX_SHADER),
            Stage::Vertex,
        ),
        pixel_shader: ShaderSet::of(memory.load_u32(device + device::PIXEL_SHADER), Stage::Pixel),
    };
    let mut state = STATE.lock().unwrap();
    let frame = &mut state.current;
    let slot = *frame.index.entry(group).or_insert_with(|| {
        frame.groups.push((group, Totals::default()));
        frame.groups.len() - 1
    });
    let totals = &mut frame.groups[slot].1;
    totals.draws += 1;
    totals.elements += u64::from(elements);
}

/// Records a clear.
pub fn record_clear() {
    if enabled() {
        STATE.lock().unwrap().current.clears += 1;
    }
}

/// Ends the frame: called by `VdSwap`.
pub fn end_frame() {
    if !enabled() {
        return;
    }
    let mut state = STATE.lock().unwrap();
    state.frame += 1;
    let number = state.frame;
    if state.stall_reported {
        let stalled = state.last_frame.map_or(0.0, |t| t.elapsed().as_secs_f64());
        eprintln!("census: frame {number} came after {stalled:.1} s");
        state.stall_reported = false;
    }
    state.last_frame = Some(Instant::now());
    let frame = std::mem::take(&mut state.current);
    let signature = frame.signature();

    if state.printed.as_ref() == Some(&signature) {
        let draws = frame.draws();
        let quiet = state.quiet.get_or_insert_with(|| Quiet {
            first: number,
            last: number,
            draws: 0,
            since: Instant::now(),
        });
        quiet.last = number;
        quiet.draws += draws;
        if quiet.since.elapsed() >= QUIET_REPORT {
            report_quiet(quiet);
            state.quiet = None;
        }
        return;
    }

    if let Some(quiet) = state.quiet.take() {
        report_quiet(&quiet);
    }
    eprint!("{}", describe(number, &frame));
    state.printed = Some(signature);
}

fn report_quiet(quiet: &Quiet) {
    let frames = quiet.last - quiet.first + 1;
    eprintln!(
        "census: frames {}-{} ({frames} in {:.1} s): like the last one printed, {:.1} draws each",
        quiet.first,
        quiet.last,
        quiet.since.elapsed().as_secs_f64(),
        quiet.draws as f64 / frames as f64
    );
}

fn describe(number: u64, frame: &Frame) -> String {
    let mut out = String::new();
    let _ = write!(out, "census: frame {number}: {} draws", frame.draws());
    if frame.clears > 0 {
        let _ = write!(out, ", {} clears", frame.clears);
    }
    if frame.groups.is_empty() {
        out += ", nothing drawn";
    }
    out += "\n";
    for (group, totals) in &frame.groups {
        let _ = writeln!(
            out,
            "census:   {:>4} x {} {}, {} {}: vs {}, ps {}",
            totals.draws,
            group.kind.describe(),
            primitive_name(group.primitive),
            totals.elements,
            group.kind.unit(),
            group.vertex_shader.describe(),
            group.pixel_shader.describe(),
        );
    }
    out
}

/// Xenos primitive types (`VGT_DRAW_INITIATOR.PRIM_TYPE`), which D3D passes
/// through as its own.
fn primitive_name(primitive: u32) -> String {
    match primitive {
        0x01 => "point list".to_owned(),
        0x02 => "line list".to_owned(),
        0x03 => "line strip".to_owned(),
        0x04 => "triangle list".to_owned(),
        0x05 => "triangle fan".to_owned(),
        0x06 => "triangle strip".to_owned(),
        0x08 => "rectangle list".to_owned(),
        0x0C => "line loop".to_owned(),
        0x0D => "quad list".to_owned(),
        0x0E => "quad strip".to_owned(),
        other => format!("primitive {other:#x}"),
    }
}
