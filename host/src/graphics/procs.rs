//! Known NVN procedures use stable native host callback identities.
#![allow(non_snake_case)]
use super::{invoke, run};

macro_rules! procedures {
    ($($name:ident => $route:ident),* $(,)?) => {
        $(extern "C" fn $name(cpu: *mut cpu::Cpu) { run(cpu, |cpu| invoke(nvn_old::native::Route::$route,stringify!($name), cpu)); })*
        pub(super) const PROCEDURES: &[(&str, cpu::GuestFn)] = &[$((stringify!($name), $name)),*];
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

pub(super) const PROCEDURE_GROUPS: &[&[(&str, cpu::GuestFn)]] = &[
    group00::PROCEDURES,
    group01::PROCEDURES,
    group02::PROCEDURES,
    group03::PROCEDURES,
    group04::PROCEDURES,
    group05::PROCEDURES,
    group06::PROCEDURES,
    group07::PROCEDURES,
    group08::PROCEDURES,
];
