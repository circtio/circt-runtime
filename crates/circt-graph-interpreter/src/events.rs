//! Combinational propagation. Bit positions follow the verified topological
//! order, so each expression is evaluated at most once per settling pass.
//! A second change to another operand before evaluation needs no extra work.
use crate::machine::Expr;
use crate::value::Id;

#[derive(Debug, Default)]
pub(crate) struct Events {
    start: Vec<usize>,
    targets: Vec<usize>,
    pending: Vec<u64>,
    first: usize,
    end: usize,
}

impl Events {
    pub fn new(order: &[Id], mut uses: Vec<Vec<Id>>, exprs: &[Expr], bank_count: usize) -> Self {
        let mut rank = vec![usize::MAX; exprs.len()];
        // A memory write can change the visible output of an asynchronous
        // read even if the enable and address signals are unchanged.
        uses.resize_with(exprs.len() + bank_count, Vec::new);
        for (i, &id) in order.iter().enumerate() {
            rank[id] = i;
            if let Expr::Read(port) = &exprs[id] {
                uses[exprs.len() + port.bank].push(id);
            }
        }
        let mut start = Vec::with_capacity(uses.len() + 1);
        let mut targets = Vec::with_capacity(uses.iter().map(Vec::len).sum());
        for readers in uses {
            start.push(targets.len());
            targets.extend(readers.iter().map(|&id| rank[id]));
        }
        start.push(targets.len());
        Self {
            start,
            targets,
            pending: vec![0; order.len().div_ceil(64)],
            first: usize::MAX,
            end: 0,
        }
    }

    pub fn clear(&mut self) {
        self.pending.fill(0);
        self.first = usize::MAX;
        self.end = 0;
    }

    #[inline]
    pub fn changed(&mut self, id: Id) {
        for &rank in &self.targets[self.start[id]..self.start[id + 1]] {
            let chunk = rank / 64;
            self.pending[chunk] |= 1 << (rank % 64);
            self.first = self.first.min(chunk);
            self.end = self.end.max(chunk + 1);
        }
    }

    #[inline]
    pub fn pop(&mut self) -> Option<usize> {
        while self.first < self.end {
            let chunk = &mut self.pending[self.first];
            if *chunk != 0 {
                let bit = chunk.trailing_zeros() as usize;
                *chunk &= *chunk - 1;
                return Some(self.first * 64 + bit);
            }
            self.first += 1;
        }
        self.first = usize::MAX;
        self.end = 0;
        None
    }
}
