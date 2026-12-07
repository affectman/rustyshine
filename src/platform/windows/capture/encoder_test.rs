//! Runs the encoder test in a child process bound to a job object, so a stuck
//! driver can be retired like a stuck capture. The host reads progress from the
//! child's stdout; in service mode the console worker owns the child and the
//! network service asks it over the console pipe.
use super::{service, service::native as service_native, video};
use crate::platform::encoder_test::{Progress, TestCommand, TestEvent, TestSnapshot, TestState};
use anyhow::{Context, Result};
use std::{
    io::{self, BufReader, BufWriter, Write},
    os::windows::{io::OwnedHandle, process::CommandExt},
    process::{Child, Command, Stdio},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

/// The whole test is planned for under a minute; a child alive past this is stuck.
const HARD_LIMIT: Duration = Duration::from_secs(100);

struct Running {
    child: Child,
    // Closing the job terminates the child, also when the host itself exits.
    job: Option<OwnedHandle>,
}

struct Job {
    snapshot: TestSnapshot,
    started: Instant,
    running: Option<Running>,
}

static JOB: Mutex<Option<Job>> = Mutex::new(None);
static RUN: AtomicU64 = AtomicU64::new(0);

fn stop(running: Running, reason: &str) {
    let Running { mut child, job } = running;
    drop(job);
    let _ = child.kill();
    let _ = child.wait();
    tracing::info!("Encoder test stopped: {reason}");
}

fn with_job<T>(f: impl FnOnce(&mut Option<Job>) -> T) -> T {
    f(&mut JOB.lock().unwrap_or_else(|e| e.into_inner()))
}

pub(in crate::platform::windows) fn local(command: TestCommand) -> TestSnapshot {
    match command {
        TestCommand::Start => start().unwrap_or_else(|error| TestSnapshot {
            run: RUN.load(Ordering::Acquire),
            state: TestState::Failed,
            error: Some(format!("{error:#}")),
            ..Default::default()
        }),
        TestCommand::Cancel => cancel("Отменено"),
        TestCommand::Status => snapshot(),
    }
}

fn snapshot() -> TestSnapshot {
    with_job(|job| match job {
        Some(job) => {
            let mut snapshot = job.snapshot.clone();
            if snapshot.state == TestState::Running {
                snapshot.elapsed_ms = job.started.elapsed().as_millis() as u32;
            }
            snapshot
        }
        None => TestSnapshot::default(),
    })
}

/// Stop a running test, e.g. because a stream is about to start.
pub(in crate::platform::windows) fn cancel(reason: &str) -> TestSnapshot {
    let running = with_job(|job| {
        let job = job.as_mut()?;
        let running = job.running.take()?;
        if job.snapshot.state == TestState::Running {
            job.snapshot.state = TestState::Cancelled;
            job.snapshot.error = Some(reason.to_owned());
            job.snapshot.progress = None;
        }
        Some(running)
    });
    if let Some(running) = running {
        stop(running, reason);
    }
    snapshot()
}

fn start() -> Result<TestSnapshot> {
    if with_job(|job| {
        job.as_ref()
            .is_some_and(|j| j.snapshot.state == TestState::Running)
    }) {
        // Two panels can press the button together; both see the same run.
        return Ok(snapshot());
    }
    let mut child = Command::new(std::env::current_exe()?)
        .arg("--encoder-test")
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .context("Не удалось запустить проверку кодирования")?;
    let stdout = child.stdout.take().context("Missing test stdout")?;
    let job = service_native::contain_capture_child(&child)
        .context("Не удалось привязать проверку к хосту")?;
    let run = RUN.fetch_add(1, Ordering::AcqRel) + 1;
    with_job(|slot| {
        if let Some(previous) = slot.take().and_then(|j| j.running) {
            stop(previous, "Новая проверка");
        }
        *slot = Some(Job {
            snapshot: TestSnapshot {
                run,
                state: TestState::Running,
                ..Default::default()
            },
            started: Instant::now(),
            running: Some(Running {
                child,
                job: Some(job),
            }),
        });
    });
    thread::Builder::new()
        .name("Encoder test reader".into())
        .spawn(move || read_events(run, BufReader::new(stdout)))?;
    thread::Builder::new()
        .name("Encoder test watchdog".into())
        .spawn(move || {
            let deadline = Instant::now() + HARD_LIMIT;
            while Instant::now() < deadline {
                thread::sleep(Duration::from_millis(500));
                if !with_job(|job| {
                    job.as_ref()
                        .is_some_and(|j| j.snapshot.run == run && j.running.is_some())
                }) {
                    return;
                }
            }
            let running = with_job(|job| {
                let job = job.as_mut().filter(|j| j.snapshot.run == run)?;
                job.snapshot.state = TestState::Failed;
                job.snapshot.error = Some("Проверка зависла и была остановлена".into());
                job.snapshot.progress = None;
                job.running.take()
            });
            if let Some(running) = running {
                stop(running, "timeout");
            }
        })?;
    Ok(snapshot())
}

fn read_events(run: u64, mut input: impl io::Read) {
    let update = |f: &mut dyn FnMut(&mut TestSnapshot)| {
        with_job(|job| {
            if let Some(job) = job.as_mut().filter(|j| j.snapshot.run == run) {
                f(&mut job.snapshot);
            }
        })
    };
    loop {
        match service::receive::<TestEvent>(&mut input) {
            Ok(TestEvent::Started { total, .. }) => update(&mut |s| {
                s.progress = Some(Progress {
                    done: 0,
                    total,
                    label: String::new(),
                })
            }),
            Ok(TestEvent::Step { done, total, label }) => update(&mut |s| {
                s.progress = Some(Progress {
                    done,
                    total,
                    label: label.clone(),
                })
            }),
            Ok(TestEvent::Result(_)) => {}
            Ok(TestEvent::Finished(outcome)) => {
                update(&mut |s| {
                    if s.state == TestState::Running {
                        s.state = TestState::Done;
                        s.progress = None;
                        s.outcome = Some(outcome.clone());
                    }
                });
                break;
            }
            Ok(TestEvent::Failed(error)) => {
                update(&mut |s| {
                    if s.state == TestState::Running {
                        s.state = TestState::Failed;
                        s.progress = None;
                        s.error = Some(error.clone());
                    }
                });
                break;
            }
            Err(error) => {
                update(&mut |s| {
                    if s.state == TestState::Running {
                        s.state = TestState::Failed;
                        s.progress = None;
                        s.error = Some(format!("Проверка прервалась: {error:#}"));
                    }
                });
                break;
            }
        }
    }
    let running = with_job(|job| {
        job.as_mut()
            .filter(|j| j.snapshot.run == run)
            .and_then(|j| j.running.take())
    });
    if let Some(running) = running {
        stop(running, "finished");
    }
}

/// The child: run the plan and report each event on stdout.
pub fn worker() -> Result<()> {
    let mut output = BufWriter::new(io::stdout().lock());
    let mut emit = |event: TestEvent| -> Result<()> {
        service::send(&mut output, &event)?;
        output.flush()?;
        Ok(())
    };
    if let Err(error) = video::bench::run(&mut emit) {
        tracing::warn!("Encoder test failed: {error:#}");
        emit(TestEvent::Failed(format!("{error:#}")))?;
    }
    Ok(())
}
