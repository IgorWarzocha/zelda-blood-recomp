use crate::{Backend, Call, ReplayOp, ResolvedView, SignalMode, WaitMode};

fn draw(n: u32) -> ReplayOp {
    ReplayOp::Draw(n)
}

fn wait(event: u64, value: u32) -> ReplayOp {
    ReplayOp::Wait {
        event,
        mode: WaitMode::Equal,
        value,
    }
}

fn signal(event: u64, value: u32) -> ReplayOp {
    ReplayOp::Signal {
        event,
        mode: SignalMode::Write,
        value,
    }
}

fn one(queue: u64, ops: Vec<ReplayOp>) -> crate::Submission {
    crate::Submission::new(queue, vec![ops])
}

fn draws(backend: &Backend) -> Vec<u32> {
    backend
        .recorded()
        .iter()
        .filter_map(|item| match &item.call {
            Call::Draw(n) => Some(*n),
            _ => None,
        })
        .collect()
}

fn words(backend: &Backend) -> Vec<Vec<u32>> {
    backend
        .recorded()
        .iter()
        .filter_map(|item| match &item.call {
            Call::Words(words) => Some(words.clone()),
            _ => None,
        })
        .collect()
}

fn samples(backend: &Backend) -> Vec<ResolvedView> {
    backend
        .recorded()
        .iter()
        .filter_map(|item| match &item.call {
            Call::Sampled(view) => Some(*view),
            _ => None,
        })
        .collect()
}

mod budget;
mod cross;
mod event;
mod list;
mod queue;
mod sample;
mod shutdown;
mod ticket;
