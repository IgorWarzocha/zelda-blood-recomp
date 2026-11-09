//! LSE signed and unsigned min/max.
//!
//! Each helper returns the value observed before the successful swap.

use crate::exclusive::Cell;

fn minmax<T, F>(addr: u64, val: T, pick: F) -> T
where
    T: Cell<Word = T> + Copy,
    F: Fn(T, T) -> T,
{
    let mut old = unsafe { T::load_relax(addr) };
    loop {
        let next = pick(old, val);
        match unsafe { T::cas_weak(addr, old, next) } {
            Ok(_) => return old,
            Err(current) => old = current,
        }
    }
}

macro_rules! minmax_fns {
    ($smax:ident, $smin:ident, $umax:ident, $umin:ident, $ty:ty, $signed:ty) => {
        /// Signed maximum. Returns the value observed before the successful swap.
        #[inline]
        pub unsafe fn $smax(addr: u64, val: $ty) -> $ty {
            minmax(addr, val, |old, val| {
                if (old as $signed) > (val as $signed) {
                    old
                } else {
                    val
                }
            })
        }

        /// Signed minimum.
        #[inline]
        pub unsafe fn $smin(addr: u64, val: $ty) -> $ty {
            minmax(addr, val, |old, val| {
                if (old as $signed) < (val as $signed) {
                    old
                } else {
                    val
                }
            })
        }

        /// Unsigned maximum.
        #[inline]
        pub unsafe fn $umax(addr: u64, val: $ty) -> $ty {
            minmax(addr, val, |old, val| if old > val { old } else { val })
        }

        /// Unsigned minimum.
        #[inline]
        pub unsafe fn $umin(addr: u64, val: $ty) -> $ty {
            minmax(addr, val, |old, val| if old < val { old } else { val })
        }
    };
}

minmax_fns!(
    atomic_smax8,
    atomic_smin8,
    atomic_umax8,
    atomic_umin8,
    u8,
    i8
);
minmax_fns!(
    atomic_smax16,
    atomic_smin16,
    atomic_umax16,
    atomic_umin16,
    u16,
    i16
);
minmax_fns!(
    atomic_smax32,
    atomic_smin32,
    atomic_umax32,
    atomic_umin32,
    u32,
    i32
);
minmax_fns!(
    atomic_smax64,
    atomic_smin64,
    atomic_umax64,
    atomic_umin64,
    u64,
    i64
);
