//! From the login password to the two things derived from it.

use crate::{hkdf, Error, Result, SecretBox};
use argon2::{Algorithm, Argon2, Block, Params, Version};
use std::sync::{Condvar, Mutex, OnceLock};
use zeroize::Zeroizing;

/// Argon2id cost parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KdfParams {
    pub memory_kib: u32,
    pub iterations: u32,
    pub parallelism: u32,
}

impl KdfParams {
    /// OWASP Password Storage Cheat Sheet: Argon2id, 19 MiB, 2 iterations,
    /// 1 lane. Also what `Argon2::default()` uses, that is, what Memex
    /// already spends on every login.
    pub const OWASP: KdfParams = KdfParams { memory_kib: 19 * 1024, iterations: 2, parallelism: 1 };
}

/// Bounds how many password hashes run at once in this process, and lends
/// them their memory.
///
/// One Argon2id run fills [`KdfParams::OWASP`]`.memory_kib` of memory and
/// keeps a core busy for its whole duration. Run without bound, a burst of
/// sign-ins takes that memory once per request in flight (64 requests:
/// more than a gigabyte, which the allocator then keeps) while finishing
/// no sooner, the cores being what limits them. With one run per core at
/// most, the requests beyond that wait their turn instead of failing, and
/// the memory is the gate's own: allocated once per turn that ever ran at
/// the same time, wiped after each use and lent to the next. A process
/// never holds more than `concurrent` such buffers.
pub struct KdfGate {
    state: Mutex<GateState>,
    freed: Condvar,
}

struct GateState {
    free: usize,
    /// Buffers of the turns that are free, at most one each.
    memory: Vec<Vec<Block>>,
}

/// The right to run one password hash, with the memory for it; both are
/// given back when dropped.
pub struct KdfPermit<'a> {
    gate: &'a KdfGate,
    memory: Vec<Block>,
}

impl KdfGate {
    pub const fn new(concurrent: usize) -> KdfGate {
        KdfGate {
            state: Mutex::new(GateState { free: concurrent, memory: Vec::new() }),
            freed: Condvar::new(),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, GateState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Waits for a turn, and for `blocks` blocks of Argon2 memory.
    pub fn enter(&self, blocks: usize) -> KdfPermit<'_> {
        let lent = {
            let mut state = self.state();
            while state.free == 0 {
                state = self.freed.wait(state).unwrap_or_else(|p| p.into_inner());
            }
            state.free -= 1;
            // One buffer leaves with each turn, so there are never more
            // buffers than turns.
            let fitting = state.memory.iter().position(|memory| memory.len() == blocks);
            match fitting {
                Some(at) => Some(state.memory.swap_remove(at)),
                None => state.memory.pop().map(|_other_size| Vec::new()),
            }
        };
        let memory = match lent {
            Some(memory) if memory.len() == blocks => memory,
            _ => vec![Block::default(); blocks],
        };
        KdfPermit { gate: self, memory }
    }
}

impl Drop for KdfPermit<'_> {
    fn drop(&mut self) {
        // What the hash left behind derives from the password.
        self.memory.fill(Block::default());
        let memory = std::mem::take(&mut self.memory);
        let mut state = self.gate.state();
        state.memory.push(memory);
        state.free += 1;
        drop(state);
        self.gate.freed.notify_one();
    }
}

fn gate() -> &'static KdfGate {
    static GATE: OnceLock<KdfGate> = OnceLock::new();
    GATE.get_or_init(|| KdfGate::new(std::thread::available_parallelism().map_or(1, |n| n.get())))
}

/// Runs one Argon2 hash of `password` into `out`, waiting for its turn:
/// every Argon2 run of the process goes through here, and there are as
/// many turns as cores it may use.
pub fn argon2_hash(
    argon2: &Argon2<'_>,
    password: &[u8],
    salt: &[u8],
    out: &mut [u8],
) -> std::result::Result<(), argon2::Error> {
    let mut turn = gate().enter(argon2.params().block_count());
    argon2.hash_password_into_with_memory(password, salt, out, &mut turn.memory)
}

/// What a password gives access to.
pub struct PasswordKeys {
    /// Proves knowledge of the password. The server stores a hash of it in
    /// place of today's password hash; it says nothing about the other key.
    pub verifier: [u8; 32],
    /// Wraps the account's private key.
    pub wrapping: WrappingKey,
}

/// Wraps the account secret key at rest.
pub struct WrappingKey(pub(crate) SecretBox);

/// Runs Argon2id once over `password` and splits the result with HKDF.
pub fn derive_password_keys(password: &[u8], salt: &[u8; 16], params: KdfParams) -> Result<PasswordKeys> {
    let params = Params::new(params.memory_kib, params.iterations, params.parallelism, Some(32))
        .map_err(|_| Error::Kdf)?;
    let mut master = Zeroizing::new([0u8; 32]);
    argon2_hash(&Argon2::new(Algorithm::Argon2id, Version::V0x13, params), password, salt, master.as_mut())
        .map_err(|_| Error::Kdf)?;
    let mut verifier = [0u8; 32];
    hkdf(None, master.as_ref(), b"memex/v1/auth-verifier", &mut verifier);
    let mut wrapping = Zeroizing::new([0u8; 32]);
    hkdf(None, master.as_ref(), b"memex/v1/key-wrapping", wrapping.as_mut());
    Ok(PasswordKeys { verifier, wrapping: WrappingKey(SecretBox::new(&wrapping)) })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAST: KdfParams = KdfParams { memory_kib: 64, iterations: 1, parallelism: 1 };

    #[test]
    fn deterministic_and_separated() {
        let a = derive_password_keys(b"correct horse", &[1; 16], FAST).unwrap();
        let b = derive_password_keys(b"correct horse", &[1; 16], FAST).unwrap();
        assert_eq!(a.verifier, b.verifier);
        let sealed = a.wrapping.0.seal(b"", b"secret");
        assert_eq!(b.wrapping.0.open(b"", &sealed).unwrap(), b"secret");

        let other_password = derive_password_keys(b"correct horsf", &[1; 16], FAST).unwrap();
        let other_salt = derive_password_keys(b"correct horse", &[2; 16], FAST).unwrap();
        for other in [other_password, other_salt] {
            assert_ne!(a.verifier, other.verifier);
            assert_eq!(other.wrapping.0.open(b"", &sealed), Err(Error::Decrypt));
        }
        // The verifier is not the wrapping key.
        assert_eq!(SecretBox::new(&a.verifier).open(b"", &sealed), Err(Error::Decrypt));
    }

    /// However many ask at once, no more than the gate allows run
    /// together, every one of them gets its turn, and the gate never
    /// holds more memory than one buffer per turn.
    #[test]
    fn the_gate_bounds_what_runs_at_once_and_everyone_gets_a_turn() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        const ALLOWED: usize = 3;
        const CALLERS: usize = 48;
        let gate = KdfGate::new(ALLOWED);
        let (running, most, done) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0));
        std::thread::scope(|scope| {
            for caller in 0..CALLERS {
                let (gate, running, most, done) = (&gate, &running, &most, &done);
                scope.spawn(move || {
                    // Mostly one size, as in production; sometimes another.
                    let blocks = if caller % 7 == 0 { 16 } else { 8 };
                    let turn = gate.enter(blocks);
                    assert_eq!(turn.memory.len(), blocks);
                    let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                    most.fetch_max(now, Ordering::SeqCst);
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    assert!(gate.state().memory.len() < ALLOWED);
                    running.fetch_sub(1, Ordering::SeqCst);
                    done.fetch_add(1, Ordering::SeqCst);
                });
            }
        });
        assert_eq!(done.load(Ordering::SeqCst), CALLERS);
        assert_eq!(most.load(Ordering::SeqCst), ALLOWED);
        // Every turn came back, with at most one buffer each.
        let state = gate.state();
        assert_eq!(state.free, ALLOWED);
        assert!(state.memory.len() <= ALLOWED);
    }

    /// A panic while hashing gives the turn back.
    #[test]
    fn a_turn_is_given_back_whatever_happens() {
        let gate = KdfGate::new(1);
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _turn = gate.enter(8);
            panic!("while hashing");
        }));
        assert!(caught.is_err());
        drop(gate.enter(8));
    }

    /// Lent memory changes nothing to the result, and is wiped on return.
    #[test]
    fn lent_memory_gives_the_same_hash_and_is_wiped() {
        let params = Params::new(64, 1, 1, Some(32)).unwrap();
        let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
        let (mut plain, mut first, mut second) = ([0u8; 32], [0u8; 32], [0u8; 32]);
        argon2.hash_password_into(b"correct horse", &[7; 16], &mut plain).unwrap();
        argon2_hash(&argon2, b"correct horse", &[7; 16], &mut first).unwrap();
        // The second run very likely reuses the buffer of the first.
        argon2_hash(&argon2, b"correct horse", &[7; 16], &mut second).unwrap();
        assert_eq!(plain, first);
        assert_eq!(plain, second);

        let gate = KdfGate::new(1);
        let mut turn = gate.enter(8);
        turn.memory.fill(Block::new());
        turn.memory[3].as_mut()[0] = 42;
        drop(turn);
        let zero = Block::default();
        assert!(gate.state().memory[0].iter().all(|block| block.as_ref() == zero.as_ref()));
    }

    #[test]
    fn refuses_impossible_parameters() {
        let params = KdfParams { memory_kib: 1, iterations: 1, parallelism: 1 };
        assert!(matches!(derive_password_keys(b"x", &[0; 16], params), Err(Error::Kdf)));
    }
}
