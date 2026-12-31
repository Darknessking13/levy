//! Isolated v1 type-level decidable-fragment constant evaluator.
//!
//! This module contains the pure, side-effect-free arithmetic core used by
//! compile-time type/const evaluation (refinement predicates, value-indexed
//! arrays, and const generic bounds).  Expressions are evaluated at their
//! declared exact integer widths using two's-complement wrapping semantics
//! with no host overflow UB (§12.5.1, §4.5).  The `Sema` adapter that resolves
//! names, calls, `len`, and `sizeof` lives in `check_fragment.rs`.
//!
//! Keeping the evaluator isolated here is deliberate: v2 `prove` will
//! translate the same fragment to SMT-LIB mathematical integers instead of
//! this wrapping evaluator (open question 8, §13.8).

use crate::types::IntTy;
use levy_ast::{BinOp, UnaryOp};

/// An exact-width integer value stored as the low `ty.bits()` bits of `bits`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FragInt {
    pub ty: IntTy,
    bits: u64,
}

/// The value kind produced by the type-level evaluator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FragValue {
    Int(FragInt),
    Bool(bool),
}

impl FragInt {
    fn mask(ty: IntTy) -> u64 {
        let bits = ty.bits();
        if bits >= 64 {
            u64::MAX
        } else {
            (1u64 << bits) - 1
        }
    }

    pub fn from_i128(ty: IntTy, value: i128) -> Self {
        let raw = (value as u128) as u64;
        Self::from_raw(ty, raw)
    }

    pub fn from_raw(ty: IntTy, raw: u64) -> Self {
        FragInt { ty, bits: raw & Self::mask(ty) }
    }

    pub fn raw(self) -> u64 {
        self.bits & Self::mask(self.ty)
    }

    pub fn ty(self) -> IntTy {
        self.ty
    }

    /// Value interpreted according to signedness (in an unbounded i128).
    pub fn to_i128(self) -> i128 {
        let raw = self.raw();
        if self.ty.is_signed() {
            let bits = self.ty.bits();
            let sign = 1u64 << (bits - 1);
            if raw & sign != 0 {
                // Sign extend through 64 bits, then widen to i128.
                let extended = raw | !Self::mask(self.ty);
                (extended as i64) as i128
            } else {
                raw as i128
            }
        } else {
            raw as i128
        }
    }

    pub fn to_u128(self) -> u128 {
        self.raw() as u128
    }

    pub fn to_i64(self) -> Option<i64> {
        let v = self.to_i128();
        if v >= i64::MIN as i128 && v <= i64::MAX as i128 {
            Some(v as i64)
        } else {
            None
        }
    }

    pub fn to_u64(self) -> Option<u64> {
        let v = self.to_i128();
        if v >= 0 && v <= u64::MAX as i128 {
            Some(v as u64)
        } else {
            None
        }
    }

    /// Convert to an array length / const capacity, requiring a non-negative
    /// value fitting the host `usize`.
    pub fn to_usize(self) -> Option<usize> {
        let v = self.to_i128();
        if v < 0 {
            return None;
        }
        let max = usize::MAX as i128;
        if v <= max {
            Some(v as usize)
        } else {
            None
        }
    }

    pub fn is_negative(self) -> bool {
        self.ty.is_signed() && self.to_i128() < 0
    }

}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FragEvalError {
    DivisionByZero,
    TypeMismatch,
}

/// Apply a unary fragment operator (`-`, `!`).
pub fn eval_unary(op: UnaryOp, v: FragValue) -> Result<FragValue, FragEvalError> {
    match (op, v) {
        (UnaryOp::Neg, FragValue::Int(a)) => {
            let raw = 0u64.wrapping_sub(a.raw());
            Ok(FragValue::Int(FragInt::from_raw(a.ty, raw)))
        }
        (UnaryOp::Not, FragValue::Bool(b)) => Ok(FragValue::Bool(!b)),
        _ => Err(FragEvalError::TypeMismatch),
    }
}

/// Apply a binary fragment operator at exact operand widths.
///
/// Arithmetic and comparisons require both operands to have the same integer
/// type.  `%` is Euclidean (always in `[0, |b|)`), matching §4.5.
pub fn eval_binary(op: BinOp, a: FragValue, b: FragValue) -> Result<FragValue, FragEvalError> {
    match (a, b) {
        (FragValue::Bool(x), FragValue::Bool(y)) => match op {
            BinOp::And => Ok(FragValue::Bool(x && y)),
            BinOp::Or => Ok(FragValue::Bool(x || y)),
            BinOp::Eq => Ok(FragValue::Bool(x == y)),
            BinOp::Ne => Ok(FragValue::Bool(x != y)),
            _ => Err(FragEvalError::TypeMismatch),
        },
        (FragValue::Int(x), FragValue::Int(y)) => {
            if x.ty != y.ty {
                return Err(FragEvalError::TypeMismatch);
            }
            let ty = x.ty;
            let mask = FragInt::mask(ty);
            let bits = ty.bits();
            let signed = ty.is_signed();
            let arith = |v: i128| FragInt::from_i128(ty, v);
            match op {
                BinOp::Add => {
                    let r = (x.raw() as u128 + y.raw() as u128) & (mask as u128);
                    Ok(FragValue::Int(FragInt::from_raw(ty, r as u64)))
                }
                BinOp::Sub => {
                    let r = (x.raw().wrapping_sub(y.raw())) & mask;
                    Ok(FragValue::Int(FragInt::from_raw(ty, r)))
                }
                BinOp::Mul => {
                    let r = (x.raw() as u128 * y.raw() as u128) & (mask as u128);
                    Ok(FragValue::Int(FragInt::from_raw(ty, r as u64)))
                }
                BinOp::Div => {
                    let yv = y.to_i128();
                    if yv == 0 {
                        return Err(FragEvalError::DivisionByZero);
                    }
                    let xv = x.to_i128();
                    // Both operands fit i128, including MIN / -1; narrow once.
                    Ok(FragValue::Int(arith(xv / yv)))
                }
                BinOp::Rem => {
                    let yv = y.to_i128();
                    if yv == 0 {
                        return Err(FragEvalError::DivisionByZero);
                    }
                    let xv = x.to_i128();
                    Ok(FragValue::Int(arith(xv.rem_euclid(yv))))
                }
                BinOp::Shl => {
                    let sh = (y.raw() as u32) & (bits - 1);
                    let r = (x.raw() << sh) & mask;
                    Ok(FragValue::Int(FragInt::from_raw(ty, r)))
                }
                BinOp::Shr => {
                    let sh = (y.raw() as u32) & (bits - 1);
                    if signed {
                        let sv = x.to_i128() as i64;
                        let r = (sv >> sh) as u64;
                        Ok(FragValue::Int(FragInt::from_raw(ty, r)))
                    } else {
                        Ok(FragValue::Int(FragInt::from_raw(ty, x.raw() >> sh)))
                    }
                }
                BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne => {
                    let (xv, yv) = if signed {
                        (x.to_i128(), y.to_i128())
                    } else {
                        (x.raw() as i128, y.raw() as i128)
                    };
                    let r = match op {
                        BinOp::Lt => xv < yv,
                        BinOp::Le => xv <= yv,
                        BinOp::Gt => xv > yv,
                        BinOp::Ge => xv >= yv,
                        BinOp::Eq => xv == yv,
                        BinOp::Ne => xv != yv,
                        _ => unreachable!(),
                    };
                    Ok(FragValue::Bool(r))
                }
                _ => Err(FragEvalError::TypeMismatch),
            }
        }
        _ => Err(FragEvalError::TypeMismatch),
    }
}

/// A small deterministic formatting helper used by tests and snapshot output.
pub fn format_value(v: FragValue) -> String {
    match v {
        FragValue::Int(i) => format!("{}:{}", i.to_i128(), i.ty.name()),
        FragValue::Bool(b) => format!("{}:bool", b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn i(ty: IntTy, v: i128) -> FragValue {
        FragValue::Int(FragInt::from_i128(ty, v))
    }

    #[test]
    fn wrapping_arithmetic_exact_width() {
        let max = i(IntTy::I8, 127);
        let one = i(IntTy::I8, 1);
        let r = eval_binary(BinOp::Add, max, one).unwrap();
        assert_eq!(r, i(IntTy::I8, -128));
        let u = eval_binary(BinOp::Add, i(IntTy::U8, 255), i(IntTy::U8, 1)).unwrap();
        assert_eq!(u, i(IntTy::U8, 0));
        let m = eval_binary(
            BinOp::Mul,
            i(IntTy::U8, 20),
            i(IntTy::U8, 20),
        )
        .unwrap();
        assert_eq!(m, i(IntTy::U8, 144));
    }

    #[test]
    fn euclidean_modulo_and_shift_mask() {
        assert_eq!(
            eval_binary(BinOp::Rem, i(IntTy::I32, -7), i(IntTy::I32, 3)).unwrap(),
            i(IntTy::I32, 2)
        );
        assert_eq!(
            eval_binary(BinOp::Rem, i(IntTy::I32, 7), i(IntTy::I32, -3)).unwrap(),
            i(IntTy::I32, 1)
        );
        assert_eq!(
            eval_binary(BinOp::Shl, i(IntTy::U8, 1), i(IntTy::U8, 9)).unwrap(),
            i(IntTy::U8, 2)
        );
    }
}
