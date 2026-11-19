//! Known NVN procedures use stable native host callback identities.
#![allow(non_snake_case)]

macro_rules! procedures {
    ($($name:ident => $route:ident),* $(,)?) => {
        $(#[cfg(feature = "legacy-nvn")] extern "C" fn $name(cpu: *mut cpu::Cpu) { crate::graphics::run(cpu, |cpu| crate::graphics::invoke(nvn_old::native::Route::$route,stringify!($name), cpu)); })*
        #[cfg(feature = "legacy-nvn")]
        pub(super) const PROCEDURES: &[(&str, cpu::GuestFn)] = &[$((stringify!($name), $name)),*];
        pub(super) mod native {
            use crate::graphics::{native_backend, run};
            $(extern "C" fn $name(cpu: *mut cpu::Cpu) {
                const OWNER: native_backend::Owner = native_backend::owner(stringify!($name));
                run(cpu, |cpu| native_backend::invoke(OWNER, stringify!($name), cpu));
            })*
            pub(crate) const PROCEDURES: &[(&str, cpu::GuestFn)] = &[$((stringify!($name), $name)),*];
        }
    };
}

mod group00;
mod group01;
mod group02;
mod group03;
mod group04;
mod group05;
mod group06;
mod group07;
mod group08;

macro_rules! catalogues {
    ($($group:ident),+) => {
        #[cfg(feature = "legacy-nvn")]
        pub(super) const PROCEDURE_GROUPS: &[&[(&str, cpu::GuestFn)]] = &[$($group::PROCEDURES),+];
        pub(super) const NATIVE_GROUPS: &[&[(&str, cpu::GuestFn)]] = &[$($group::native::PROCEDURES),+];
    }
}
catalogues!(
    group00, group01, group02, group03, group04, group05, group06, group07, group08
);
