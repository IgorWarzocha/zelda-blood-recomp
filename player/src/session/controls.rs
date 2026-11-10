//! Keyboard/gamepad menu edges, sampled on the SDL window thread.

use crate::menu::Controls;
use input::{KeyId, KeyboardMouse, Sampler};

#[derive(Default)]
pub(super) struct Held {
    f1: bool,
    escape: bool,
    f10: bool,
    up: bool,
    down: bool,
    left: bool,
    right: bool,
    accept: bool,
    cancel: bool,
    tab_next: bool,
    tab_prev: bool,
    click: bool,
}

impl super::Session {
    pub(super) fn controls(&mut self) -> Controls {
        let mut sampler = Sampler::new();
        let pad = sampler.poll_ui();
        let menu_edge = sampler.take_menu_edge();
        let overlay_edge = sampler.take_overlay_edge();
        let keys = KeyboardMouse;
        let pointer = keys.pointer();
        let f1 = keys.f1_down();
        let escape = keys.escape_down();
        let f10 = keys.f10_down();
        let up = keys.key_down(KeyId::UP)
            || pad.buttons.contains(input::Action::Up)
            || pad.buttons.contains(input::Action::StickLUp);
        let down = keys.key_down(KeyId::DOWN)
            || pad.buttons.contains(input::Action::Down)
            || pad.buttons.contains(input::Action::StickLDown);
        let left = keys.key_down(KeyId::LEFT)
            || pad.buttons.contains(input::Action::Left)
            || pad.buttons.contains(input::Action::StickLLeft);
        let right = keys.key_down(KeyId::RIGHT)
            || pad.buttons.contains(input::Action::Right)
            || pad.buttons.contains(input::Action::StickLRight);
        let accept = keys.key_down(KeyId::ENTER) || pad.buttons.contains(input::Action::A);
        let cancel = pad.buttons.contains(input::Action::B);
        let tab_next = keys.key_down(KeyId::E) || pad.buttons.contains(input::Action::R);
        let tab_prev = keys.key_down(KeyId::Q) || pad.buttons.contains(input::Action::L);
        let click = keys.key_down(KeyId::MOUSE_L);
        let controls = Controls {
            toggle_menu: edge(f1, self.held.f1) || menu_edge,
            cancel: edge(escape, self.held.escape) || edge(cancel, self.held.cancel),
            overlay: edge(f10, self.held.f10) || overlay_edge,
            up: edge(up, self.held.up),
            down: edge(down, self.held.down),
            left: edge(left, self.held.left),
            right: edge(right, self.held.right),
            accept: edge(accept, self.held.accept),
            tab_next: edge(tab_next, self.held.tab_next),
            tab_prev: edge(tab_prev, self.held.tab_prev),
            click: edge(click, self.held.click),
            pointer,
        };
        self.held = Held {
            f1,
            escape,
            up,
            down,
            left,
            right,
            accept,
            cancel,
            tab_next,
            tab_prev,
            click,
            f10,
        };
        controls
    }
}

fn edge(now: bool, was: bool) -> bool {
    now && !was
}
