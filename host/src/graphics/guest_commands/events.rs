//! CPU event operations use the guest's actual atomic storage word.
use super::{BootFault, Call, GuestDevice, add, fault};

pub(super) struct Event {
    pool: u64,
    offset: u64,
    address: u64,
}

pub(super) fn invoke(
    guest: &mut GuestDevice,
    call: &mut Call<'_>,
    name: &str,
) -> Result<bool, BootFault> {
    let x = call.cpu.x;
    let events = &mut guest.commands.events;
    let open = || {
        events
            .get(&x[0])
            .ok_or_else(|| fault(("invalid NVN event", x[0])))
    };
    match name {
        "nvnEventBuilderSetDefaults" => call.write(x[0], &[0; 16])?,
        "nvnEventBuilderSetStorage" => {
            let mut bytes = [0; 16];
            bytes[..8].copy_from_slice(&x[1].to_le_bytes());
            bytes[8..].copy_from_slice(&x[2].to_le_bytes());
            call.write(x[0], &bytes)?;
        }
        "nvnEventBuilderGetMemoryPool" => {
            call.cpu.x[0] = u64::from_le_bytes(call.read_array(x[0])?);
        }
        "nvnEventBuilderGetMemoryOffset" => {
            call.cpu.x[0] = u64::from_le_bytes(call.read_array(add(x[0], 8)?)?);
        }
        "nvnEventBuilderGetStorage" => {
            let [pool, offset] = storage(call, x[0])?;
            call.write(x[1], &pool.to_le_bytes())?;
            call.write(x[2], &offset.to_le_bytes())?;
        }
        "nvnEventInitialize" => {
            if events.contains_key(&x[0]) {
                return Err(fault(("NVN event already initialized", x[0])));
            }
            let [pool, offset] = storage(call, x[1])?;
            let address = if pool != 0 && offset <= i64::MAX as u64 {
                guest.resources.pool_cpu_range(pool, offset, 4)?
            } else {
                None
            };
            let Some(address) = address.filter(|a| a % 4 == 0) else {
                call.cpu.x[0] = 0;
                return Ok(true);
            };
            call.atomic_load_u32(address)?;
            let mut bytes = [0; 16];
            bytes[..4].copy_from_slice(b"EVNT");
            bytes[8..].copy_from_slice(&address.to_le_bytes());
            call.write(x[0], &bytes)?;
            // Initialization attaches to the current value; it does not clear.
            events.insert(
                x[0],
                Event {
                    pool,
                    offset,
                    address,
                },
            );
            call.cpu.x[0] = 1;
        }
        "nvnEventFinalize" => {
            open()?;
            call.write(x[0], &[0; 4])?;
            events.remove(&x[0]);
        }
        "nvnEventGetMemoryPool" => call.cpu.x[0] = open()?.pool,
        "nvnEventGetMemoryOffset" => call.cpu.x[0] = open()?.offset,
        "nvnEventGetValue" => call.cpu.x[0] = u64::from(call.atomic_load_u32(open()?.address)?),
        "nvnEventSignal" => {
            let address = open()?.address;
            let value = x[2] as u32;
            match x[1] {
                0 => call.atomic_store_u32(address, value)?,
                1 => {
                    call.atomic_add_u32(address, value)?;
                }
                mode => return Err(fault(("invalid NVN event signal mode", mode))),
            }
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn storage(call: &Call<'_>, address: u64) -> Result<[u64; 2], BootFault> {
    let bytes: [u8; 16] = call.read_array(address)?;
    Ok([
        u64::from_le_bytes(bytes[..8].try_into().unwrap()),
        u64::from_le_bytes(bytes[8..].try_into().unwrap()),
    ])
}
