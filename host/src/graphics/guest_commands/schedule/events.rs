//! Recorded event signals stay on the native queue. A current known producer
//! can satisfy a GPU wait through its real retained receipt; CPU observers and
//! unproved/external conditions keep canonical publication and the original wait.
use super::super::events::Action;
use super::*;

pub(super) fn advance(
    action: &Action,
    queue: &mut Queue,
    gpu: &mut Gpu<'_>,
    native: &mut Ready,
) -> Result<Option<Block>, BootFault> {
    match action {
        Action::Signal {
            word, add, value, ..
        } => {
            let program = match action.signal_program(gpu.device, gpu.space) {
                Ok(program) => program,
                Err(error) => {
                    flush(queue, gpu, native, "event-signal-error")?;
                    if let Some(tail) = &queue.tail
                        && !tail.completed().map_err(fault)?
                    {
                        return Ok(Some(Block::Physical(
                            tail.clone(),
                            "event-signal-validation",
                        )));
                    }
                    return Err(error);
                }
            };
            native.push(program);
            if native.full() {
                flush(queue, gpu, native, "ready-limit")?;
            }
            platform::frame_trace::event(
                "nvn_event_device_signal",
                format_args!(
                    "word={} queue_identity={} value={value} add={add}",
                    word.address(),
                    queue.identity,
                ),
            );
            Ok(None)
        }
        Action::Wait { word, wrap, value } => {
            // Commit any preceding native writer before selecting its exact
            // receipt. This cut submits work; it does not wait for completion.
            flush(queue, gpu, native, "wait-event")?;
            if let Some((current, producer)) = gpu.resources.event_producer(gpu.space, word)? {
                let ready = if *wrap {
                    current.wrapping_sub(*value) as i32 >= 0
                } else {
                    current == *value
                };
                platform::frame_trace::event(
                    "nvn_event_device_wait",
                    format_args!(
                        "word={} queue_identity={} producer={} current={current} value={value} wrap={wrap} ready={ready}",
                        word.address(),
                        queue.identity,
                        producer.value(),
                    ),
                );
                if ready {
                    queue.tail = Some(gpu.device.queue_wait(&producer).map_err(fault)?);
                    return Ok(None);
                }
                return Ok(Some(if producer.completed().map_err(fault)? {
                    Block::GuestWord(word.address())
                } else {
                    Block::Physical(producer, "event-condition")
                }));
            }
            match action.observe_wait(
                queue.identity,
                queue.tail.as_ref().map(nvn::Submission::value),
                gpu.space,
                gpu.resources,
            )? {
                Some(true) => Ok(None),
                Some(false) => Ok(Some(Block::GuestWord(word.address()))),
                None => Ok(Some(Block::Publish(word.address()))),
            }
        }
    }
}
