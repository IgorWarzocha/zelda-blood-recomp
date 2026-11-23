//! Exact A/B input fragments from the previous batch in a legal-entry region.
use super::*;

#[derive(Clone, Copy)]
struct Input<const N: usize> {
    registers: [u8; N],
    planes: [Option<u32>; 2],
}

impl<const N: usize> Input<N> {
    fn new(registers: [u8; N]) -> Self {
        Self {
            registers,
            planes: [None; 2],
        }
    }

    fn invalidate(&mut self, width: u8, writes: &BTreeSet<u8>) {
        if registers(self.registers, width).any(|reg| writes.contains(&reg)) {
            self.planes = [None; 2];
        }
    }
}

fn registers<const N: usize>(bases: [u8; N], width: u8) -> impl Iterator<Item = u8> {
    bases
        .into_iter()
        .filter(|&base| base != 255)
        .flat_map(move |base| base..base + width)
}

pub(super) struct Operands {
    pub depth: u8,
    a: Input<1>,
    b: [Input<2>; 2],
    groups: usize,
}

impl Operands {
    pub fn new(words: &[Word], depth: u8) -> Self {
        Self {
            depth,
            a: Input::new([words[0].bits(24, 8) as u8]),
            b: std::array::from_fn(|group| {
                Input::new(std::array::from_fn(|column| {
                    words
                        .get(group * 2 + column)
                        .map_or(255, |word| word.bits(32, 8) as u8)
                }))
            }),
            groups: words.len().div_ceil(2),
        }
    }

    pub fn reuse(&mut self, previous: &Self) {
        if self.depth != previous.depth {
            return;
        }
        if self.a.registers == previous.a.registers {
            self.a.planes = previous.a.planes;
        }
        for input in &mut self.b[..self.groups] {
            if let Some(prior) = previous.b[..previous.groups]
                .iter()
                .find(|prior| prior.registers == input.registers && prior.planes[0].is_some())
            {
                input.planes = prior.planes;
            }
        }
    }

    // Drop on any possible write, even a predicated/faulting one or a still
    // deferred accumulator output. Scratch bank changes cannot affect SSA.
    pub fn invalidate(&mut self, writes: &BTreeSet<u8>) {
        self.a.invalidate(self.depth / 4, writes);
        for input in &mut self.b[..self.groups] {
            input.invalidate(self.depth / 8, writes);
        }
    }

    pub fn registers(&self) -> impl Iterator<Item = u8> {
        registers(self.a.registers, self.depth / 4).chain(
            self.b[..self.groups]
                .iter()
                .flat_map(move |input| registers(input.registers, self.depth / 8)),
        )
    }

    pub fn a_stage(&self, k: usize) -> Option<[u8; 2]> {
        let base = self.a.registers[0] + k as u8 * 2;
        self.a.planes[k].is_none().then_some([base, base + 1])
    }

    pub fn b_stage(&self, group: usize, k: usize) -> Option<[u8; 2]> {
        let input = &self.b[group];
        input.planes[k].is_none().then(|| {
            input
                .registers
                .map(|base| if base == 255 { base } else { base + k as u8 })
        })
    }

    pub fn a(&mut self, k: usize) -> &mut Option<u32> {
        &mut self.a.planes[k]
    }

    pub fn b(&mut self, group: usize, k: usize) -> &mut Option<u32> {
        &mut self.b[group].planes[k]
    }
}
