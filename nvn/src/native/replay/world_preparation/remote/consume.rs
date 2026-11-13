//! Fairly drain both CPU nodes into one bounded desktop driver admission stream.
use super::*;
use progress::{Node, Work};
use std::sync::mpsc::{self, Receiver, TryRecvError};

enum Local {
    Event(sources::Event),
    Finished(Result<sources::Sources, Error>),
}

impl Session {
    pub(in crate::native::replay::world_preparation) fn consume(
        mut self,
        executor: &mut Executor,
        root: &Path,
        digests: &[[u8; 32]],
        recipes: &[native_shader::recipes::Recipe],
    ) -> Result<(), Error> {
        let work_id = work_identity(root, digests, recipes)?;
        self.check_work(
            self.inventory
                .as_ref()
                .ok_or_else(|| failure("inventory not received"))?,
            &work_id,
            digests.len(),
            recipes.len(),
        )?;
        let mut work = Work::new(digests, recipes, self.server_share)?;
        let assigned = work.local_indices.clone();
        let target = CpuPreparationTarget::from(executor.gpu.native_capabilities());
        let template = executor.native_compiler.fork_worker();
        let fault_source = executor.native_fault_source;
        eprintln!(
            "nvn: hybrid CPU work local={} server={} server_share={} global={} ownership=disjoint-exact-cover driver=one-bounded-stream",
            assigned.len(),
            work.remote_indices.len(),
            self.server_share,
            digests.len() + recipes.len()
        );
        let installed = std::thread::scope(|scope| {
            let (tx, rx) = mpsc::sync_channel(16);
            let producer = scope.spawn(move || {
                let result = sources::compile_filtered(
                    root,
                    digests,
                    recipes,
                    target,
                    fault_source,
                    template,
                    &assigned,
                    |event| {
                        tx.send(Local::Event(event))
                            .map_err(|_| failure("hybrid owner stopped local admission"))
                    },
                );
                let _ = tx.send(Local::Finished(result));
            });
            let result = self.run(executor, root, &work_id, &mut work, &rx);
            // A failed owner must unblock every sender before joining. The normal
            // source consumer then cancels, drains and joins its supervised jobs.
            drop(rx);
            let joined = producer.join();
            match (result, joined) {
                (Err(error), _) => Err(error),
                (Ok(_), Err(_)) => Err(failure("local preparation coordinator panicked")),
                (Ok(installed), Ok(())) => Ok(installed),
            }
        })?;
        self.completed = true;
        eprintln!(
            "nvn: hybrid CPU preparation complete local_events={} local_compute={} server_events={} server_compute={} typed={} unavailable={} desktop_native_pipelines_installed={installed}; exact global union, no remote-miss fallback or gameplay acceptance",
            work.local.events,
            work.local.artifacts,
            work.remote.events,
            work.remote.artifacts,
            work.local.typed + work.remote.typed,
            work.local.unavailable + work.remote.unavailable
        );
        Ok(())
    }

    fn run(
        &mut self,
        executor: &mut Executor,
        root: &Path,
        work_id: &str,
        work: &mut Work<'_>,
        local: &Receiver<Local>,
    ) -> Result<usize, Error> {
        let target = CpuPreparationTarget::from(executor.gpu.native_capabilities());
        let mut compiler = executor.native_compiler.fork_worker();
        let mut driver = install::Session::begin(executor)?;
        let (mut local_finished, mut remote_finished) = (false, false);
        self.acknowledge(0)?;
        while !local_finished || !remote_finished {
            self.check_failure()?;
            let mut received = false;
            if !local_finished {
                match local.try_recv() {
                    Ok(Local::Event(event)) => {
                        arrivals::admit(event, Node::Local, work, &mut driver, executor)?;
                        received = true;
                    }
                    Ok(Local::Finished(result)) => {
                        let sources = result?;
                        work.check_local(&sources)?;
                        for worker in sources.compilers {
                            executor
                                .native_compiler
                                .merge_prepared(worker)
                                .map_err(failure)?;
                        }
                        work.local_active = 0;
                        local_finished = true;
                        received = true;
                    }
                    Err(TryRecvError::Empty) => (),
                    Err(TryRecvError::Disconnected) => {
                        return Err(failure(
                            "local preparation stream disconnected before its outcome",
                        ));
                    }
                }
            }
            if !remote_finished {
                if let Some(line) = self.next_line()? {
                    let event = arrivals::decode(
                        &line,
                        work,
                        &mut compiler,
                        root,
                        target,
                        executor.native_fault_source,
                    )?;
                    arrivals::admit(event, Node::Server, work, &mut driver, executor)?;
                    self.acknowledge(work.remote.events)?;
                    received = true;
                } else if let Some(done) = self.header("done.tsv")? {
                    self.check_work(&done, work_id, work.digests.len(), work.recipes.len())?;
                    work.check_remote(&done)?;
                    if !self.pending.is_empty() {
                        return Err(failure("truncated server outcome at completion"));
                    }
                    remote_finished = true;
                    received = true;
                }
            }
            driver.poll(executor)?;
            executor.hybrid_preparation_progress(work.snapshot())?;
            if !received {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        work.check_complete()?;
        driver.finish(executor)
    }

    fn check_work(
        &self,
        header: &Header,
        work: &str,
        sources: usize,
        recipes: usize,
    ) -> Result<(), Error> {
        check_identity(header, self.optimize, self.server_share)?;
        if field(header, "work")? != work
            || number(header, "sources")? != sources
            || number(header, "recipes")? != recipes
        {
            return Err(failure(
                "published inputs differ from server work identity/counts",
            ));
        }
        Ok(())
    }

    fn acknowledge(&self, processed: usize) -> Result<(), Error> {
        self.atomic("ack", format!("{processed}\n").as_bytes())
    }
}
