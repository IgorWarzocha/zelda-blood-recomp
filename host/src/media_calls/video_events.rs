//! Real guest SystemEvent objects, backed by kernel events created by the SDK.

use audio::codec::{DECODERS, FENCE_TAG, SLOTS, SlotState, WAITERS};
use kernel::{EventId, Handle, HandleObject};

use super::video::{self, Binding, State, fault, run, state};
use crate::{active, fault::BootFault};

pub(super) fn event_for(cpu: &mut cpu::Cpu, key: u64) -> Result<(u64, EventId), BootFault> {
    if key == 0 {
        return Err(fault("codec: null event object"));
    }
    if let Some(binding) = state(|state| {
        Ok(state
            .events
            .get(&key)
            .map(|event| (event.address, event.event)))
    })? {
        return binding
            .1
            .map(|id| (binding.0, id))
            .ok_or_else(|| fault("codec: concurrent event initialization"));
    }
    let (address, functions) = state(|state| {
        if state.events.contains_key(&key) {
            return Err(fault("codec: concurrent event initialization"));
        }
        if state.events.len() >= 64 {
            return Err(fault("codec: too many event objects"));
        }
        let functions = state
            .functions
            .ok_or_else(|| fault("codec: guest event functions not configured"))?;
        let address = active::with_space(|space| space.kernel_alloc(0x100, 16))
            .map_err(|detail| BootFault::Memory { detail })?
            .get();
        state.events.insert(
            key,
            Binding {
                address,
                event: None,
            },
        );
        Ok((address, functions))
    })?;
    let result = crate::native::call(cpu, functions.create, &[address, 0, 1])?;
    if result != 0 {
        return Err(fault(format!(
            "codec: CreateSystemEvent failed {result:#x}"
        )));
    }
    let writable = crate::native::call(cpu, functions.writable, &[address])? as u32;
    let id = active::with_kernel(|kernel| {
        match kernel
            .handles
            .get(Handle::from_raw(writable))
            .map_err(|detail| BootFault::Kernel { pc: cpu.pc, detail })?
        {
            Some(HandleObject::Event {
                id,
                end: kernel::EventEnd::Writable,
            }) => Ok(*id),
            _ => Err(fault("codec: SDK returned an invalid writable event")),
        }
    })?;
    state(|state| {
        state
            .events
            .get_mut(&key)
            .ok_or_else(|| fault("codec event disappeared"))?
            .event = Some(id);
        Ok(())
    })?;
    Ok((address, id))
}

pub(super) fn signal(event: EventId) -> Result<(), BootFault> {
    active::with_kernel(|kernel| {
        kernel
            .signal_event(event)
            .map_err(|detail| BootFault::Kernel { pc: 0, detail })
    })
}

pub(super) fn wake_ready(state: &mut State) -> Vec<EventId> {
    let tokens: Vec<_> = state
        .decoders
        .decoders
        .iter()
        .flatten()
        .flat_map(|decoder| {
            decoder
                .slots
                .iter()
                .enumerate()
                .filter(|(_, slot)| slot.state == SlotState::Filled)
                .map(move |(index, _)| decoder.fence(index as u32))
        })
        .collect();
    let waiters = &mut state.waiters;
    let events = &state.events;
    tokens
        .into_iter()
        .flat_map(|token| waiters.remove(&token).unwrap_or_default())
        .filter_map(|key| events.get(&key).and_then(|binding| binding.event))
        .collect()
}

pub(super) fn token_ready(state: &State, token: u32) -> Result<bool, BootFault> {
    let decoder = (token >> 8 & 0xff) as usize;
    let index = (token & 0xff) as usize;
    if token & 0xffff0000 != FENCE_TAG || decoder >= DECODERS || index >= SLOTS {
        return Err(fault(format!("codec: unsupported sync point {token:#x}")));
    }
    let decoder = state.decoders.decoders[decoder]
        .as_ref()
        .ok_or_else(|| fault("codec: fence has no live decoder"))?;
    let slot = &decoder.slots[index];
    if slot.pool == 0 || (slot.state == SlotState::Free && slot.nv12.is_empty()) {
        return Err(fault("codec: fence has no reserved decoder buffer"));
    }
    Ok(slot.state != SlotState::Waiting)
}

pub(super) fn clear(cpu: &mut cpu::Cpu, address: u64) -> Result<(), BootFault> {
    let function = state(|state| {
        state
            .functions
            .map(|f| f.clear)
            .ok_or_else(|| fault("codec event functions missing"))
    })?;
    crate::native::call(cpu, function, &[address])?;
    Ok(())
}

pub(super) extern "C" fn create(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        let key = cpu.x[0];
        event_for(cpu, key)?;
        Ok(0)
    });
}

pub(super) extern "C" fn request(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        let key = cpu.x[0];
        let token = u32::from_le_bytes(video::read(cpu.x[1], 4, cpu)?.try_into().unwrap());
        let (address, id) = event_for(cpu, key)?;
        clear(cpu, address)?;
        let ready = state(|state| {
            if token_ready(state, token)? {
                return Ok(true);
            }
            let waiters = state.waiters.entry(token).or_default();
            if !waiters.contains(&key) {
                if waiters.len() >= WAITERS {
                    return Err(fault("codec: too many fence waiters"));
                }
                waiters.push(key);
            }
            Ok(false)
        })?;
        if ready {
            signal(id)?;
        }
        Ok(0)
    });
}

pub(super) extern "C" fn cancel(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        let key = cpu.x[0];
        let (address, _) = event_for(cpu, key)?;
        state(|state| {
            for waiters in state.waiters.values_mut() {
                waiters.retain(|entry| *entry != key);
            }
            Ok(())
        })?;
        clear(cpu, address)?;
        Ok(0)
    });
}

pub(super) extern "C" fn try_point(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        let token = u32::from_le_bytes(video::read(cpu.x[0], 4, cpu)?.try_into().unwrap());
        state(|state| token_ready(state, token).map(u64::from))
    });
}

pub(super) extern "C" fn try_event(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        let key = cpu.x[0];
        let (address, _) = event_for(cpu, key)?;
        let function = state(|state| {
            state
                .functions
                .map(|f| f.try_wait)
                .ok_or_else(|| fault("codec event functions missing"))
        })?;
        crate::native::call(cpu, function, &[address]).map(|value| value & 1)
    });
}

pub(super) extern "C" fn holder(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        let holder = cpu.x[0];
        let key = cpu.x[1];
        let (address, _) = event_for(cpu, key)?;
        let function = state(|state| {
            state
                .functions
                .map(|f| f.holder)
                .ok_or_else(|| fault("codec event functions missing"))
        })?;
        crate::native::call(cpu, function, &[holder, address])?;
        Ok(0)
    });
}
