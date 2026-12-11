use std::collections::VecDeque;
use std::panic;
use std::sync::{Arc, mpsc};
use std::thread;

use anyhow::{Context, Result, anyhow};

/// Items that may be read ahead of those that were collected. This bounds the memory that is
/// used when items are read faster than they are worked on.
const READ_AHEAD: usize = 4;

/// Calls `work` on every item with each of the states, and then `collect` with the item and the
/// results, which are in the order of the states. Returns the states.
///
/// Each state has a thread of its own, unless there is only one. The items are read and
/// collected on the calling thread, in their order. The first error ends the run.
pub fn work_on_each<S: Send, T: Send + Sync, R: Send>(
    mut states: Vec<S>,
    mut items: impl Iterator<Item = Result<T>>,
    work: impl Fn(&mut S, &T) -> R + Sync,
    mut collect: impl FnMut(&T, Vec<R>) -> Result<()>,
) -> Result<Vec<S>> {
    if states.len() <= 1 {
        for item in items {
            let item = item?;
            let results = states.iter_mut().map(|state| work(state, &item)).collect();
            collect(&item, results)?;
        }
        return Ok(states);
    }
    let stopped = || anyhow!("a worker thread stopped");
    thread::scope(|scope| {
        // Returning drops the senders, which ends the threads. The scope then waits for them, and
        // panics if one of them did
        let mut threads = Vec::new();
        for mut state in states {
            let (item_sender, item_receiver) = mpsc::channel::<Arc<T>>();
            let (result_sender, result_receiver) = mpsc::channel();
            let work = &work;
            let thread = move || {
                for item in item_receiver {
                    if result_sender.send(work(&mut state, &item)).is_err() {
                        break;
                    }
                }
                state
            };
            let handle = (thread::Builder::new().spawn_scoped(scope, thread))
                .context("failed to start a worker thread")?;
            threads.push((item_sender, result_receiver, handle));
        }
        let mut read_ahead = VecDeque::new();
        let mut ended = false;
        while !ended {
            let mut keep = READ_AHEAD;
            match items.next() {
                Some(item) => {
                    let item = Arc::new(item?);
                    for (sender, ..) in &threads {
                        sender.send(Arc::clone(&item)).map_err(|_| stopped())?;
                    }
                    read_ahead.push_back(item);
                }
                None => (ended, keep) = (true, 0),
            }
            while read_ahead.len() > keep
                && let Some(item) = read_ahead.pop_front()
            {
                let results: Result<Vec<R>, _> = (threads.iter())
                    .map(|(_, receiver, _)| receiver.recv())
                    .collect();
                collect(&item, results.map_err(|_| stopped())?)?;
            }
        }
        let mut states = Vec::new();
        for (sender, _, handle) in threads {
            drop(sender);
            let state = handle.join();
            states.push(state.unwrap_or_else(|payload| panic::resume_unwind(payload)));
        }
        Ok(states)
    })
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::time::Duration;

    use anyhow::bail;

    use super::*;

    const STATES: [u64; 4] = [0, 1, 2, 8];

    /// Each state is its index and the sum of the items that it worked on.
    fn sums(states: u64, sum: u64) -> Vec<(u64, u64)> {
        (0..states).map(|index| (index, sum)).collect()
    }

    /// The result is the item multiplied by the index of the state. Later states are slower.
    fn add((index, sum): &mut (u64, u64), item: &u64) -> u64 {
        thread::sleep(Duration::from_micros(*index * 100));
        *sum += item;
        item * *index
    }

    #[test]
    fn collects_results_in_order() {
        for states in STATES {
            let mut collected = Vec::new();
            let items = (0..100).map(Ok);
            let summed = work_on_each(sums(states, 0), items, add, |item, results| {
                collected.push((*item, results));
                Ok(())
            })
            .unwrap();

            let expected: Vec<_> = (0..100)
                .map(|item| (item, (0..states).map(|index| item * index).collect()))
                .collect();
            assert_eq!(collected, expected, "{states} states");
            assert_eq!(summed, sums(states, 4950));
        }
    }

    #[test]
    fn handles_no_items() {
        for states in STATES {
            let summed = work_on_each(sums(states, 0), (0..0).map(Ok), add, |_, _| {
                panic!("nothing to collect")
            })
            .unwrap();
            assert_eq!(summed, sums(states, 0));
        }
    }

    #[test]
    fn limits_items_read_ahead() {
        for states in STATES {
            let collected = Cell::new(0);
            let items = (0..200_u64).map(|item| {
                assert!(item - collected.get() <= READ_AHEAD as u64);
                Ok(item)
            });
            work_on_each(sums(states, 0), items, add, |_, _| {
                collected.set(collected.get() + 1);
                Ok(())
            })
            .unwrap();
            assert_eq!(collected.get(), 200);
        }
    }

    #[test]
    fn stops_at_first_error() {
        for states in STATES {
            // Reading fails
            let items = (0..100).map(|item| if item == 50 { bail!("item") } else { Ok(item) });
            let mut collected = 0;
            let err = work_on_each(sums(states, 0), items, add, |_, _| {
                collected += 1;
                Ok(())
            })
            .unwrap_err();
            assert_eq!(err.to_string(), "item");
            assert!(collected <= 50);

            // Collecting fails
            let mut collected = 0;
            let err = work_on_each(sums(states, 0), (0..100).map(Ok), add, |_, _| {
                collected += 1;
                if collected == 3 {
                    bail!("collect")
                } else {
                    Ok(())
                }
            })
            .unwrap_err();
            assert_eq!(err.to_string(), "collect");
            assert_eq!(collected, 3);
        }
    }

    #[test]
    fn passes_on_panic() {
        for states in [1, 2, 8] {
            let work = |state: &mut (u64, u64), item: &u64| {
                assert!(state.0 != 0 || *item != 50, "work panicked");
                *item
            };
            let result = panic::catch_unwind(|| {
                work_on_each(sums(states, 0), (0..100).map(Ok), work, |_, _| Ok(()))
            });

            assert!(result.is_err(), "{states} states");
        }
    }
}
