//! Queues between threads: `std::sync::mpsc` as far as it is used here, in
//! a tenth of its code. The standard library's holds three kinds of queue
//! and compiles all three for every type sent; this one is a list behind a
//! lock, and what goes through it here (a row of a picture, a block of
//! sound) takes far longer to make than the lock to pass.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

/// How often a receiver looks again before it sleeps.
const LOOKS: u32 = 7;

/// What both ends hold.
struct Shared<Item> {
    state: Mutex<State<Item>>,
    /// Something came, or the last sender went.
    came: Condvar,
    /// Something was taken, or the receiver went.
    went: Condvar,
}

struct State<Item> {
    items: VecDeque<Item>,
    /// How many may wait.
    room: usize,
    senders: usize,
    has_receiver: bool,
    /// Threads waiting to receive and to send, which alone need waking.
    receiving: usize,
    sending: usize,
}

impl<Item> Shared<Item> {
    fn lock(&self) -> MutexGuard<'_, State<Item>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The other end is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Disconnected;

/// The end that sends; there may be several.
pub struct Sender<Item>(Arc<Shared<Item>>);

/// The end that receives.
pub struct Receiver<Item>(Arc<Shared<Item>>);

/// A queue without a limit.
pub fn channel<Item>() -> (Sender<Item>, Receiver<Item>) {
    sync_channel(usize::MAX)
}

/// A queue in which `room` items may wait: a sender waits for the next to
/// be taken when it is full.
pub fn sync_channel<Item>(room: usize) -> (Sender<Item>, Receiver<Item>) {
    let shared = Arc::new(Shared {
        state: Mutex::new(State {
            items: VecDeque::new(),
            room,
            senders: 1,
            has_receiver: true,
            receiving: 0,
            sending: 0,
        }),
        came: Condvar::new(),
        went: Condvar::new(),
    });
    (Sender(shared.clone()), Receiver(shared))
}

impl<Item> Sender<Item> {
    /// Sends an item, waiting for room; an error when no one will take it.
    pub fn send(&self, item: Item) -> Result<(), Disconnected> {
        let mut state = self.0.lock();
        while state.has_receiver && state.items.len() >= state.room {
            state.sending += 1;
            state = self
                .0
                .went
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
            state.sending -= 1;
        }
        self.put(state, item)
    }

    /// Sends an item if there is room for it now; it is dropped if not.
    pub fn try_send(&self, item: Item) -> Result<(), Disconnected> {
        let state = self.0.lock();
        if state.items.len() >= state.room {
            return Err(Disconnected);
        }
        self.put(state, item)
    }

    fn put(&self, mut state: MutexGuard<'_, State<Item>>, item: Item) -> Result<(), Disconnected> {
        if !state.has_receiver {
            return Err(Disconnected);
        }
        state.items.push_back(item);
        let is_awaited = state.receiving > 0;
        drop(state);
        if is_awaited {
            self.0.came.notify_one();
        }
        Ok(())
    }
}

impl<Item> Clone for Sender<Item> {
    fn clone(&self) -> Self {
        self.0.lock().senders += 1;
        Sender(self.0.clone())
    }
}

impl<Item> Drop for Sender<Item> {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        state.senders -= 1;
        let is_last = state.senders == 0;
        drop(state);
        if is_last {
            self.0.came.notify_all();
        }
    }
}

impl<Item> Receiver<Item> {
    /// The next item, waiting for it; an error when none is left and no one
    /// will send another.
    pub fn recv(&self) -> Result<Item, Disconnected> {
        let mut state = self.0.lock();
        let mut looks = 0;
        loop {
            if let Some(item) = state.items.pop_front() {
                self.make_room(state);
                return Ok(item);
            }
            if state.senders == 0 {
                return Err(Disconnected);
            }
            // It is often about to come: some looks, each after twice the
            // time, cost less than being put to sleep and woken.
            if looks < LOOKS {
                drop(state);
                for _ in 0..1 << looks {
                    std::hint::spin_loop();
                }
                looks += 1;
                state = self.0.lock();
                continue;
            }
            state.receiving += 1;
            state = self
                .0
                .came
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
            state.receiving -= 1;
        }
    }

    /// The next item, if there is one now.
    pub fn try_recv(&self) -> Option<Item> {
        let mut state = self.0.lock();
        let item = state.items.pop_front();
        if item.is_some() {
            self.make_room(state);
        }
        item
    }

    /// Wakes a sender that waits for the room there is now.
    fn make_room(&self, state: MutexGuard<'_, State<Item>>) {
        let is_awaited = state.sending > 0;
        drop(state);
        if is_awaited {
            self.0.went.notify_one();
        }
    }
}

impl<Item> Drop for Receiver<Item> {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        state.has_receiver = false;
        let items = std::mem::take(&mut state.items);
        drop(state);
        self.0.went.notify_all();
        drop(items);
    }
}

/// The items as they come, until no one will send another.
impl<Item> Iterator for Receiver<Item> {
    type Item = Item;

    fn next(&mut self) -> Option<Item> {
        self.recv().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_sent_comes_out_once_and_in_order() {
        for room in [1, 4, usize::MAX] {
            let (sender, receiver) = sync_channel(room);
            let other = sender.clone();
            let mut taken: Vec<u32> = std::thread::scope(|scope| {
                scope.spawn(move || (0..5000).for_each(|item| sender.send(item).unwrap()));
                scope.spawn(move || (5000..9000).for_each(|item| other.send(item).unwrap()));
                receiver.collect()
            });
            let first: Vec<u32> = taken.iter().copied().filter(|item| *item < 5000).collect();
            assert!(first.is_sorted());
            taken.sort_unstable();
            assert!(taken.into_iter().eq(0..9000));
        }
    }

    #[test]
    fn an_end_that_is_gone_is_told() {
        let (sender, receiver) = sync_channel(1);
        assert_eq!(receiver.try_recv(), None);
        assert_eq!(sender.try_send(1), Ok(()));
        assert_eq!(sender.try_send(2), Err(Disconnected));
        std::thread::scope(|scope| {
            // Waits for room, which never comes.
            let waiting = scope.spawn(|| sender.send(3));
            std::thread::sleep(std::time::Duration::from_millis(5));
            drop(receiver);
            assert_eq!(waiting.join().unwrap(), Err(Disconnected));
        });
        let (sender, receiver) = channel();
        sender.send(1).unwrap();
        drop(sender);
        assert_eq!(receiver.recv(), Ok(1));
        assert_eq!(receiver.recv(), Err(Disconnected));
    }
}
