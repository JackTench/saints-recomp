//! Fixes to the game's own code, where it relies on something the runtime
//! does not give it. Each says what the original does and why it needs
//! changing.

use crate::kernel;

/// bdNetImpl (Demonware's networking, statically linked): the guest
/// address of the socket dispatcher, made once bdNet has an address and is
/// ready (its state, at +164, is 2). Null until then.
const BDNET_DISPATCHER: u32 = 80;

/// Whether the bdNetImpl at `bdnet` has its socket dispatcher, which it
/// gets only once it is ready: never, offline (XNetGetTitleXnAddr gives no
/// address).
fn bdnet_has_dispatcher(bdnet: u32) -> bool {
    kernel::get().memory.load_u32(bdnet + BDNET_DISPATCHER) != 0
}

guest_hook! {
    /// `bdNetImpl::receiveAndDispatchAll` (bdNet-xbox.cpp), which the game
    /// calls every frame (from 0x82356998) on its bdNet object, whatever its
    /// state. If bdNet is not ready, the original only logs "not ready to
    /// work" and goes on to read packets through the null dispatcher. bdNet
    /// never becomes ready here, so there is nothing to receive: skip the
    /// call until there is a dispatcher. Nothing reads the result.
    "826EDEB0" => fn bdnet_receive_and_dispatch_all(ctx, base) calls original_receive_and_dispatch_all {
        if !bdnet_has_dispatcher(ctx.r3.u32()) {
            return;
        }
        // SAFETY: the recompiled original, with the guest state it was called with.
        unsafe { original_receive_and_dispatch_all(ctx, base) };
    }
}

guest_hook! {
    /// bdNetImpl's pump of its dispatcher (`lwz r3,80(r3); b 0x8274E020`),
    /// which the same game function calls every frame, at 0x82356D84,
    /// whatever bdNet's state. The dispatcher's pump runs the QoS probes
    /// (bdQoSProbe::pump) through it, so with no dispatcher it reads null
    /// memory: skip it, as there is nothing to pump. The caller does not read
    /// the result. The dispatcher pump's other callers are bdNetImpl's
    /// shutdown (0x826EE190), which checks for the dispatcher itself, and a
    /// dispatcher method.
    "826EDEA8" => fn bdnet_pump_dispatcher(ctx, base) calls original_pump_dispatcher {
        if !bdnet_has_dispatcher(ctx.r3.u32()) {
            return;
        }
        // SAFETY: the recompiled original, with the guest state it was called with.
        unsafe { original_pump_dispatcher(ctx, base) };
    }
}
