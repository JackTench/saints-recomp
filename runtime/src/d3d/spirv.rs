//! What the runtime needs to know of a compiled shader, read from its
//! SPIR-V: the descriptor bindings it declares, and which vertex input
//! locations it takes. Only decorations and variables are read; the build
//! checked the modules are valid.

use std::collections::{HashMap, HashSet};

/// SPIR-V's numbers for what is read.
const OP_VARIABLE: u32 = 59;
const OP_DECORATE: u32 = 71;
const DECORATION_LOCATION: u32 = 30;
const DECORATION_BINDING: u32 = 33;
const DECORATION_DESCRIPTOR_SET: u32 = 34;
const STORAGE_CLASS_INPUT: u32 = 1;
/// The header's words, before the first instruction.
const HEADER_WORDS: usize = 5;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reflection {
    /// The (set, binding) of every resource declared. A resource without a
    /// set is in set 0, as in Vulkan.
    pub bindings: Vec<(u32, u32)>,
    /// The input locations taken, a bit each: for a vertex shader, the
    /// vertex attributes it reads.
    pub input_locations: u64,
}

impl Reflection {
    pub fn read(words: &[u32]) -> Reflection {
        let mut sets = HashMap::new();
        let mut bindings = Vec::new();
        let mut locations = HashMap::new();
        let mut inputs = HashSet::new();
        let mut at = HEADER_WORDS;
        while let Some(&first) = words.get(at) {
            let (count, opcode) = ((first >> 16) as usize, first & 0xFFFF);
            let Some(operands) = words.get(at + 1..at + count) else {
                break; // Truncated, or a zero count.
            };
            match (opcode, operands) {
                (OP_DECORATE, &[target, decoration, value, ..]) => match decoration {
                    DECORATION_DESCRIPTOR_SET => {
                        sets.insert(target, value);
                    }
                    DECORATION_BINDING => bindings.push((target, value)),
                    DECORATION_LOCATION => {
                        locations.insert(target, value);
                    }
                    _ => {}
                },
                (OP_VARIABLE, &[_, id, STORAGE_CLASS_INPUT, ..]) => {
                    inputs.insert(id);
                }
                _ => {}
            }
            at += count;
        }
        Reflection {
            bindings: bindings
                .into_iter()
                .map(|(target, binding)| (sets.get(&target).copied().unwrap_or(0), binding))
                .collect(),
            input_locations: locations
                .iter()
                .filter(|(id, location)| inputs.contains(id) && **location < 64)
                .fold(0, |mask, (_, location)| mask | 1 << location),
        }
    }

    /// The bindings in `set` below `count` (at most 128), a bit each.
    pub fn bindings_in(&self, set: u32, count: u32) -> u128 {
        self.bindings
            .iter()
            .filter(|&&(s, binding)| s == set && binding < count.min(128))
            .fold(0, |mask, &(_, binding)| mask | 1 << binding)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn instruction(opcode: u32, operands: &[u32]) -> Vec<u32> {
        let mut words = vec![((operands.len() as u32 + 1) << 16) | opcode];
        words.extend_from_slice(operands);
        words
    }

    #[test]
    fn reads_bindings_and_inputs() {
        let mut words = vec![0x0723_0203, 0x0001_0500, 0, 100, 0];
        words.extend(instruction(17, &[1])); // OpCapability Shader
        words.extend(instruction(OP_DECORATE, &[7, DECORATION_DESCRIPTOR_SET, 1]));
        words.extend(instruction(OP_DECORATE, &[7, DECORATION_BINDING, 3]));
        words.extend(instruction(OP_DECORATE, &[8, DECORATION_BINDING, 2]));
        // An input at location 2, an output at location 0.
        words.extend(instruction(OP_DECORATE, &[9, DECORATION_LOCATION, 2]));
        words.extend(instruction(OP_DECORATE, &[10, DECORATION_LOCATION, 0]));
        words.extend(instruction(OP_VARIABLE, &[20, 9, STORAGE_CLASS_INPUT]));
        words.extend(instruction(OP_VARIABLE, &[21, 10, 3]));
        let reflection = Reflection::read(&words);
        let mut bindings = reflection.bindings.clone();
        bindings.sort();
        assert_eq!(bindings, vec![(0, 2), (1, 3)]);
        assert_eq!(reflection.input_locations, 1 << 2);
        assert_eq!(reflection.bindings_in(1, 32), 1 << 3);
        assert_eq!(reflection.bindings_in(0, 32), 1 << 2);

        // Truncated: what came before is still read.
        words.extend([(5 << 16) | OP_DECORATE, 1]);
        assert_eq!(Reflection::read(&words).bindings.len(), 2);
    }
}
