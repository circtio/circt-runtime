//! Scalar arithmetic. The common path stays in immediate, canonical integers.
//! A value is signed according to its source type, then recast at every sink.
use crate::{BigInt, Error, Result, Value};
use num_traits::{One, ToPrimitive, Zero};

pub(crate) const INFER: u32 = u32::MAX;
pub(crate) const MAX_BITS: u32 = (1 << 24) - 1;
pub(crate) type Id = usize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Uint,
    Sint,
    Clock,
    Reset,
    AsyncReset,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Ty {
    pub width: u32,
    pub kind: Kind,
}

impl Ty {
    pub const AUTO: Self = Self {
        width: INFER,
        kind: Kind::Uint,
    };
    pub fn signed(self) -> bool {
        self.kind == Kind::Sint
    }
    pub fn check(self) -> Result<Self> {
        if self.width > MAX_BITS || (self.signed() && self.width == 0) {
            Err(Error::msg(format!(
                "invalid or unresolved bit width {}",
                self.width
            )))
        } else {
            Ok(self)
        }
    }
    pub fn merge(self, other: Self) -> Self {
        Self {
            width: self.width.max(other.width),
            ..self
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) enum Word {
    #[default]
    X,
    Small(i128),
    Wide(Box<BigInt>),
}

impl Word {
    pub const ZERO: Self = Self::Small(0);
    pub const ONE: Self = Self::Small(1);
    pub fn value(&self) -> Value {
        match self {
            Self::X => None,
            Self::Small(n) => Some((*n).into()),
            Self::Wide(n) => Some((**n).clone()),
        }
    }
    pub fn from_value(v: Value, ty: Ty) -> Self {
        v.map_or(Self::X, |x| Self::from_big(x, ty))
    }
    pub fn index(&self) -> Option<usize> {
        if let Self::Small(n) = self {
            usize::try_from(*n).ok()
        } else {
            None
        }
    }
    pub fn cast(&self, ty: Ty) -> Self {
        match self {
            Self::X => Self::X,
            Self::Small(x) => Self::from_small(*x, ty),
            Self::Wide(x) => Self::from_big((**x).clone(), ty),
        }
    }
    pub fn from_small(v: i128, ty: Ty) -> Self {
        let w = ty.width;
        if w == 0 {
            return Self::ZERO;
        }
        if w >= 128 {
            if ty.signed() || v >= 0 {
                return Self::Small(v);
            }
            return Self::from_big(v.into(), ty);
        }
        let mask = (1_u128 << w) - 1;
        let bits = v as u128 & mask;
        let extend = ty.signed() && bits >> (w - 1) != 0;
        Self::Small((if extend { bits | !mask } else { bits }) as i128)
    }
    pub fn from_big(mut v: BigInt, ty: Ty) -> Self {
        if ty.width == 0 {
            return Self::ZERO;
        }
        if let Some(n) = v.to_i128() {
            if ty.width < 128 || ty.signed() || n >= 0 {
                return Self::from_small(n, ty);
            }
        }
        // A wide value already in range needs no temporary power-of-two mask.
        if (ty.signed() && v.bits() < u64::from(ty.width))
            || (!ty.signed()
                && v.sign() != num_bigint::Sign::Minus
                && v.bits() <= u64::from(ty.width))
        {
            return Self::Wide(Box::new(v));
        }
        let modulus = BigInt::one() << ty.width;
        v &= &modulus - 1;
        if ty.signed() && v.bit(u64::from(ty.width) - 1) {
            v -= modulus;
        }
        v.to_i128()
            .map(Self::Small)
            .unwrap_or_else(|| Self::Wide(Box::new(v)))
    }
    pub fn parse(s: &str, ty: Ty) -> Result<Self> {
        Ok(Self::from_big(integer(s)?, ty))
    }
}

pub(crate) fn integer(s: &str) -> Result<BigInt> {
    if !s
        .strip_prefix('-')
        .unwrap_or(s)
        .bytes()
        .all(|x| x.is_ascii_digit())
    {
        return Err(Error::msg("expected a decimal integer"));
    }
    s.parse()
        .map_err(|_| Error::msg("expected a decimal integer"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op {
    AsUInt,
    AsSInt,
    AsClock,
    AsAsyncReset,
    Cvt,
    Neg,
    Not,
    Andr,
    Orr,
    Xorr,
    Pad,
    Tail,
    Head,
    Shl,
    Shr,
    Bits,
    Add,
    Sub,
    AddWrap,
    SubWrap,
    Mul,
    Div,
    Rem,
    Lt,
    Leq,
    Gt,
    Geq,
    Eq,
    Neq,
    And,
    Or,
    Xor,
    Cat,
    Dshl,
    Dshlw,
    Dshr,
    Mux,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Prim {
    pub op: Op,
    pub args: [Id; 3],
    params: [u32; 2],
    signed_wrap: bool,
}

impl Prim {
    pub fn new(name: &str, args: &[Id], params: &[u32], signed: bool) -> Result<Self> {
        use Op::*;
        let op = match name {
            "asUInt" => AsUInt,
            "asSInt" => AsSInt,
            "asClock" => AsClock,
            "asAsyncReset" => AsAsyncReset,
            "cvt" => Cvt,
            "neg" => Neg,
            "not" => Not,
            "andr" => Andr,
            "orr" => Orr,
            "xorr" => Xorr,
            "pad" => Pad,
            "tail" => Tail,
            "head" => Head,
            "shl" => Shl,
            "shr" => Shr,
            "bits" => Bits,
            "add" => Add,
            "sub" => Sub,
            "add_wrap" => AddWrap,
            "sub_wrap" => SubWrap,
            "mul" => Mul,
            "div" => Div,
            "rem" => Rem,
            "lt" => Lt,
            "leq" => Leq,
            "gt" => Gt,
            "geq" => Geq,
            "eq" => Eq,
            "neq" => Neq,
            "and" => And,
            "or" => Or,
            "xor" => Xor,
            "cat" => Cat,
            "dshl" => Dshl,
            "dshlw" => Dshlw,
            "dshr" => Dshr,
            "mux" => Mux,
            _ => return Err(Error::msg(format!("unsupported primitive {name}"))),
        };
        let param_count = match op {
            Bits => 2,
            Pad | Tail | Head | Shl | Shr => 1,
            _ => 0,
        };
        let mut result = Self {
            op,
            args: [0; 3],
            params: [0; 2],
            signed_wrap: signed,
        };
        if args.len() != result.arity() || params.len() != param_count {
            return Err(Error::msg(format!("invalid arity for {name}")));
        }
        if params.iter().any(|&n| n > MAX_BITS) {
            return Err(Error::msg(format!("invalid parameter for {name}")));
        }
        if signed && !matches!(op, AddWrap | SubWrap) {
            return Err(Error::msg(
                "signed flag is only legal on wrapping operations",
            ));
        }
        result.args[..args.len()].copy_from_slice(args);
        result.params[..params.len()].copy_from_slice(params);
        Ok(result)
    }

    fn arity(&self) -> usize {
        use Op::*;
        match self.op {
            Mux => 3,
            AsUInt | AsSInt | AsClock | AsAsyncReset | Cvt | Neg | Not | Andr | Orr | Xorr
            | Pad | Tail | Head | Shl | Shr | Bits => 1,
            _ => 2,
        }
    }
    pub fn inputs(&self) -> &[Id] {
        &self.args[..self.arity()]
    }

    pub fn infer(&self, types: &[Ty]) -> Result<Ty> {
        use Kind::*;
        use Op::*;
        let a = types[self.args[0]];
        let b = types[self.args[1]];
        let n = self.params[0];
        let lo = self.params[1];
        let err = || Error::msg(format!("invalid widths or parameters for {:?}", self.op));
        let int = if a.signed() { Sint } else { Uint };
        let arity = self.arity();
        if self.inputs().iter().any(|&i| types[i].width == INFER) {
            return Ok(Ty::AUTO);
        }
        let dual = if arity > 1 {
            a.width.max(b.width)
        } else {
            a.width
        };
        let (width, kind) = match self.op {
            Eq | Neq | Lt | Leq | Gt | Geq | Andr | Orr | Xorr => (1, Uint),
            AsClock | AsAsyncReset => {
                if a.width != 1 {
                    return Err(err());
                }
                (
                    1,
                    if self.op == AsClock {
                        Clock
                    } else {
                        AsyncReset
                    },
                )
            }
            Mux => {
                let c = types[self.args[2]];
                if a.width != 1 || b.signed() != c.signed() {
                    return Err(err());
                }
                return b.merge(c).check();
            }
            Add | Sub => (dual + 1, int),
            // FIRRTL tail returns unsigned bits. The explicit flag restores
            // signedness when requested by the frontend.
            AddWrap | SubWrap => (dual, if self.signed_wrap { Sint } else { Uint }),
            Mul => (a.width + b.width, int),
            Div => (a.width + u32::from(a.signed()), int),
            Rem => (a.width.min(b.width), int),
            And | Or | Xor => (dual, Uint),
            AsUInt | Not => (a.width, Uint),
            AsSInt => (a.width, Sint),
            Neg => (a.width + 1, Sint),
            Cvt => (a.width + u32::from(!a.signed()), Sint),
            Cat => (a.width + b.width, Uint),
            Dshl => (
                a.width
                    .checked_add(1u32.checked_shl(b.width).ok_or_else(err)? - 1)
                    .ok_or_else(err)?,
                int,
            ),
            Shl => (a.width.checked_add(n).ok_or_else(err)?, int),
            Shr => (a.width.saturating_sub(n).max(u32::from(a.signed())), int),
            Dshr | Dshlw => (a.width, int),
            Pad => (a.width.max(n), int),
            Head if n <= a.width => (n, Uint),
            Tail if n <= a.width => (a.width - n, Uint),
            Bits if n < a.width && n >= lo => (n - lo + 1, Uint),
            _ => return Err(err()),
        };
        if matches!(self.op, Dshl | Dshr | Dshlw) && b.signed() {
            return Err(err());
        }
        Ty { width, kind }.check()
    }

    pub fn run(&self, values: &[Word], types: &[Ty], out: Ty) -> Word {
        use Op::*;
        let [x, y, z] = self.args;
        let a = &values[x];
        if self.op == Mux {
            return match a {
                Word::Small(1) => values[y].cast(out),
                Word::Small(0) => values[z].cast(out),
                _ => Word::X,
            };
        }
        let b = if self.arity() == 1 {
            &Word::ZERO
        } else {
            &values[y]
        };
        if self.op == And && (a == &Word::ZERO || b == &Word::ZERO) {
            return Word::ZERO;
        }
        if matches!(a, Word::X) || matches!(b, Word::X) {
            return Word::X;
        }
        let aw = types[x].width;
        let bw = if self.arity() > 1 { types[y].width } else { 0 };
        if aw < 128 && bw < 128 && out.width < 128 {
            if let (Word::Small(left), Word::Small(right)) = (a, b) {
                return Word::from_small(
                    match self.small(*left, *right, aw, bw, out.width) {
                        Some(v) => v,
                        None => return Word::X,
                    },
                    out,
                );
            }
        }
        let left = a.value().unwrap();
        let right = b.value().unwrap();
        let [n, lo] = self.params;
        let mask = |width: u32| (BigInt::one() << width) - BigInt::one();
        let val = match self.op {
            Add | AddWrap => left + right,
            Sub | SubWrap => left - right,
            Mul => left * right,
            Div | Rem if right.is_zero() => return Word::X,
            Div => left / right,
            Rem => left % right,
            Lt => return boolean(left < right),
            Leq => return boolean(left <= right),
            Gt => return boolean(left > right),
            Geq => return boolean(left >= right),
            Eq => return boolean(left == right),
            Neq => return boolean(left != right),
            And => left & right,
            Or => left | right,
            Xor => left ^ right,
            Neg => -left,
            Not => !left,
            Shl => left << n,
            Shr => left >> n.min(aw),
            Dshl | Dshlw => {
                let shift = right.to_u32().unwrap_or(u32::MAX);
                if shift >= out.width {
                    return Word::ZERO;
                }
                left << shift
            }
            Dshr => left >> right.to_u32().unwrap_or(aw).min(aw),
            Cat => (left << bw) | (right & mask(bw)),
            Bits => left >> lo,
            Head => left >> (aw - n),
            Andr => return boolean((&left & mask(aw)) == mask(aw)),
            Orr => return boolean(!left.is_zero()),
            Xorr => return boolean((left & mask(aw)).to_biguint().unwrap().count_ones() % 2 == 1),
            AsUInt | AsSInt | AsClock | AsAsyncReset | Cvt | Tail | Pad => left,
            Mux => unreachable!(),
        };
        Word::from_big(val, out)
    }
    #[inline]
    fn small(&self, a: i128, b: i128, aw: u32, bw: u32, w: u32) -> Option<i128> {
        use Op::*;
        let [n, lo] = self.params;
        let mask = |width: u32| ((1u128 << width) - 1) as i128;
        Some(match self.op {
            Add | AddWrap => a.wrapping_add(b),
            Sub | SubWrap => a.wrapping_sub(b),
            Mul => a.wrapping_mul(b),
            Div | Rem if b == 0 => return None,
            Div => a / b,
            Rem => a % b,
            Lt => i128::from(a < b),
            Leq => i128::from(a <= b),
            Gt => i128::from(a > b),
            Geq => i128::from(a >= b),
            Eq => i128::from(a == b),
            Neq => i128::from(a != b),
            And => a & b,
            Or => a | b,
            Xor => a ^ b,
            Neg => -a,
            Not => !a,
            Shl => a << n,
            Shr => a >> n.min(aw),
            Dshl | Dshlw => {
                if b >= i128::from(w) {
                    0
                } else {
                    a << b
                }
            }
            Dshr => a >> b.min(aw.into()),
            Cat => (a << bw) | (b & mask(bw)),
            Bits => a >> lo,
            Head => a >> (aw - n),
            Andr => i128::from((a & mask(aw)) == mask(aw)),
            Orr => i128::from(a != 0),
            Xorr => i128::from((a & mask(aw)).count_ones() & 1),
            AsUInt | AsSInt | AsClock | AsAsyncReset | Cvt | Tail | Pad => a,
            Mux => unreachable!(),
        })
    }
}
fn boolean(v: bool) -> Word {
    if v {
        Word::ONE
    } else {
        Word::ZERO
    }
}
