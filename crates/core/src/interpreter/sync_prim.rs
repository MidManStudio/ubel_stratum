// src/interpreter/sync_prim.rs
//! The built-in synchronisation objects (docs/ASYNC_SYNC_DESIGN.md, AS5).
//!
//! A program holds one as `Value::Sync(Arc<SyncObject>)`. The handle is shared, not copied: a clone,
//! or a send to a task, reaches the same object, because a copy of a lock or a counter would not
//! be the lock or the counter. AS5a has `Atomic`, AS5b has `Mutex` and `RwLock`, AS5c has
//! `Channel` and AS5d has `Condvar`, `Semaphore` and `Barrier`, each a further variant of
//! `SyncObject`.
//!
//! # `Atomic`
//!
//! An `Atomic<T>` holds an integer of any width, or a `bool`, as the bits of one `AtomicU64` in a
//! canonical form: a signed value is sign-extended, an unsigned one zero-extended, a `bool` is 0 or
//! 1. Every operation is sequentially consistent, which is what the interpreter promises for every
//! ordering (a weaker one is only observable in native code). A read-modify-write is one
//! `fetch_update`, so it is atomic for a narrow width too: the arithmetic wraps at the width of the
//! type, as the arithmetic of the plain integer does.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

use super::barrier::BarrierCell;
use super::channel::ChannelCell;
use super::condvar::CondvarCell;
use super::lock::LockCell;
use super::semaphore::SemaphoreCell;
use super::value::Value;

/// The width and signedness of what an `Atomic` holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScalarKind {
    Bool,
    /// `int`, `long`, `i64` and `isize`: the one 64-bit signed representation.
    Int,
    I8,
    I16,
    I32,
    U8,
    U16,
    U32,
    /// `u64`, `ulong` and `usize`.
    UInt,
}

impl ScalarKind {
    /// The name the program uses for it, for messages.
    pub fn name(self) -> &'static str {
        match self {
            ScalarKind::Bool => "bool",
            ScalarKind::Int  => "int",
            ScalarKind::I8   => "i8",
            ScalarKind::I16  => "i16",
            ScalarKind::I32  => "i32",
            ScalarKind::U8   => "u8",
            ScalarKind::U16  => "u16",
            ScalarKind::U32  => "u32",
            ScalarKind::UInt => "u64",
        }
    }

    fn signed(self) -> bool {
        matches!(self, ScalarKind::Int | ScalarKind::I8 | ScalarKind::I16 | ScalarKind::I32)
    }

    /// The canonical bits of `raw`: truncated to the width and then sign- or zero-extended.
    fn canon(self, raw: u64) -> u64 {
        match self {
            ScalarKind::Bool => (raw != 0) as u64,
            ScalarKind::Int | ScalarKind::UInt => raw,
            ScalarKind::I8  => raw as i8 as i64 as u64,
            ScalarKind::I16 => raw as i16 as i64 as u64,
            ScalarKind::I32 => raw as i32 as i64 as u64,
            ScalarKind::U8  => raw as u8 as u64,
            ScalarKind::U16 => raw as u16 as u64,
            ScalarKind::U32 => raw as u32 as u64,
        }
    }

    /// The value that the canonical bits stand for.
    fn value(self, bits: u64) -> Value {
        match self {
            ScalarKind::Bool => Value::Bool(bits != 0),
            ScalarKind::Int  => Value::Int(bits as i64),
            ScalarKind::I8   => Value::I8(bits as i64 as i8),
            ScalarKind::I16  => Value::I16(bits as i64 as i16),
            ScalarKind::I32  => Value::I32(bits as i64 as i32),
            ScalarKind::U8   => Value::U8(bits as u8),
            ScalarKind::U16  => Value::U16(bits as u16),
            ScalarKind::U32  => Value::U32(bits as u32),
            ScalarKind::UInt => Value::UInt(bits),
        }
    }
}

/// The kind and the canonical bits of a value that an `Atomic` can hold.
pub fn scalar_of(v: &Value) -> Option<(ScalarKind, u64)> {
    Some(match v {
        Value::Bool(b) => (ScalarKind::Bool, *b as u64),
        Value::Int(n)  => (ScalarKind::Int, *n as u64),
        Value::I8(n)   => (ScalarKind::I8, *n as i64 as u64),
        Value::I16(n)  => (ScalarKind::I16, *n as i64 as u64),
        Value::I32(n)  => (ScalarKind::I32, *n as i64 as u64),
        Value::U8(n)   => (ScalarKind::U8, *n as u64),
        Value::U16(n)  => (ScalarKind::U16, *n as u64),
        Value::U32(n)  => (ScalarKind::U32, *n as u64),
        Value::UInt(n) => (ScalarKind::UInt, *n),
        _ => return None,
    })
}

/// The read-modify-write operations of an `Atomic`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AtomicOp {
    Add,
    Sub,
    And,
    Or,
    Xor,
    Min,
    Max,
}

impl AtomicOp {
    /// `fetch_add` and the like: the method name of the operation.
    pub fn from_method(name: &str) -> Option<AtomicOp> {
        Some(match name {
            "fetch_add" => AtomicOp::Add,
            "fetch_sub" => AtomicOp::Sub,
            "fetch_and" => AtomicOp::And,
            "fetch_or"  => AtomicOp::Or,
            "fetch_xor" => AtomicOp::Xor,
            "fetch_min" => AtomicOp::Min,
            "fetch_max" => AtomicOp::Max,
            _ => return None,
        })
    }
}

/// An integer or a `bool` that many threads can read and change without a lock of the program's.
pub struct AtomicCell {
    kind: ScalarKind,
    bits: AtomicU64,
}

impl AtomicCell {
    /// A cell holding `v`, which has to be an integer or a `bool`.
    pub fn new(v: &Value) -> Result<AtomicCell, String> {
        match scalar_of(v) {
            Some((kind, bits)) => Ok(AtomicCell { kind, bits: AtomicU64::new(bits) }),
            None => Err(format!("an `Atomic` holds an integer or a `bool`, not {}", v.type_name())),
        }
    }

    pub fn kind(&self) -> ScalarKind {
        self.kind
    }

    /// The bits for a value that has to be of the kind of this cell.
    fn bits_of(&self, v: &Value) -> Result<u64, String> {
        match scalar_of(v) {
            Some((kind, bits)) if kind == self.kind => Ok(bits),
            _ => Err(format!("this `Atomic` holds a {}, got {}", self.kind.name(), v.type_name())),
        }
    }

    pub fn load(&self) -> Value {
        self.kind.value(self.bits.load(Ordering::SeqCst))
    }

    pub fn store(&self, v: &Value) -> Result<(), String> {
        let bits = self.bits_of(v)?;
        self.bits.store(bits, Ordering::SeqCst);
        Ok(())
    }

    /// Put `v` in and give back what was there.
    pub fn swap(&self, v: &Value) -> Result<Value, String> {
        let bits = self.bits_of(v)?;
        Ok(self.kind.value(self.bits.swap(bits, Ordering::SeqCst)))
    }

    /// Replace the contents with `new` when they are `expected`. True when that happened.
    pub fn compare_exchange(&self, expected: &Value, new: &Value) -> Result<bool, String> {
        let (e, n) = (self.bits_of(expected)?, self.bits_of(new)?);
        Ok(self.bits.compare_exchange(e, n, Ordering::SeqCst, Ordering::SeqCst).is_ok())
    }

    /// `fetch_add` and the like: apply `op` with `operand`, and give back the value before.
    pub fn fetch(&self, op: AtomicOp, operand: &Value) -> Result<Value, String> {
        if self.kind == ScalarKind::Bool && !matches!(op, AtomicOp::And | AtomicOp::Or | AtomicOp::Xor) {
            return Err("a `bool` `Atomic` has `fetch_and`, `fetch_or` and `fetch_xor` only".to_string());
        }
        let rhs  = self.bits_of(operand)?;
        let kind = self.kind;
        let old = self
            .bits
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |cur| Some(kind.canon(apply(kind, op, cur, rhs))))
            .expect("the update always gives a value");
        Ok(kind.value(old))
    }
}

/// `cur op rhs` for canonical bits of `kind`, before the result is cut to the width.
fn apply(kind: ScalarKind, op: AtomicOp, cur: u64, rhs: u64) -> u64 {
    match op {
        AtomicOp::Add => cur.wrapping_add(rhs),
        AtomicOp::Sub => cur.wrapping_sub(rhs),
        AtomicOp::And => cur & rhs,
        AtomicOp::Or  => cur | rhs,
        AtomicOp::Xor => cur ^ rhs,
        AtomicOp::Min | AtomicOp::Max => {
            let less = if kind.signed() { (cur as i64) < (rhs as i64) } else { cur < rhs };
            match (op, less) {
                (AtomicOp::Min, true) | (AtomicOp::Max, false) => cur,
                _ => rhs,
            }
        }
    }
}

/// What a `Value::Sync` handle points at.
pub enum SyncObject {
    Atomic(AtomicCell),
    /// `Mutex<T>` (AS5b): a lock around a value, taken by `lock()` for as long as the guard lasts.
    Mutex(LockCell),
    /// `RwLock<T>` (AS5b): many readers or one writer, taken by `read()` and `write()`.
    RwLock(LockCell),
    /// `AsyncMutex<T>` (AS5e part 2): a `Mutex` that is taken with `await m.lock()`, and whose guard may be
    /// held across an `await`.
    AsyncMutex(LockCell),
    /// `Channel<T>` (AS5c): a queue that tasks send values into and receive values from.
    Channel(ChannelCell),
    /// `Condvar` (AS5d): the queue of tasks that wait for a change under a `Mutex`.
    Condvar(CondvarCell),
    /// `Semaphore` (AS5d): a count of permits that tasks acquire and release.
    Semaphore(SemaphoreCell),
    /// `Barrier` (AS5d): holds each task until a number of them have arrived, then lets them go.
    Barrier(BarrierCell),
}

impl SyncObject {
    /// The name of the type, for `type_name` and messages.
    pub fn type_name(&self) -> &'static str {
        match self {
            SyncObject::Atomic(_) => "Atomic",
            SyncObject::Mutex(_)  => "Mutex",
            SyncObject::RwLock(_) => "RwLock",
            SyncObject::AsyncMutex(_) => "AsyncMutex",
            SyncObject::Channel(_) => "Channel",
            SyncObject::Condvar(_) => "Condvar",
            SyncObject::Semaphore(_) => "Semaphore",
            SyncObject::Barrier(_) => "Barrier",
        }
    }

    /// The lock of a `Mutex`, an `AsyncMutex` or a `RwLock`.
    pub fn lock_cell(&self) -> Option<&LockCell> {
        match self {
            SyncObject::Mutex(l) | SyncObject::RwLock(l) | SyncObject::AsyncMutex(l) => Some(l),
            SyncObject::Atomic(_)
            | SyncObject::Channel(_)
            | SyncObject::Condvar(_)
            | SyncObject::Semaphore(_)
            | SyncObject::Barrier(_) => None,
        }
    }

    /// How a print shows it: `Atomic(5)`, `Mutex(5)`, `Semaphore(2 available)`. A lock shows the contents as the last guard that
    /// changed them left them, and never waits for the lock.
    pub fn describe(&self) -> String {
        match self {
            SyncObject::Atomic(c) => format!("Atomic({})", c.load()),
            SyncObject::Mutex(l) | SyncObject::RwLock(l) | SyncObject::AsyncMutex(l) => {
                format!("{}({})", self.type_name(), l.load())
            }
            SyncObject::Channel(c) => {
                format!("Channel({} queued{})", c.len(), if c.is_closed() { ", closed" } else { "" })
            }
            SyncObject::Condvar(c) => format!("Condvar({} waiting)", c.waiting()),
            SyncObject::Semaphore(s) => format!("Semaphore({} available)", s.available()),
            SyncObject::Barrier(b) => format!("Barrier({} of {} waiting)", b.waiting(), b.parties()),
        }
    }
}

impl fmt::Debug for SyncObject {
    // A debug print never waits for anything.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SyncObject::Atomic(c) => write!(f, "Atomic<{}>", c.kind().name()),
            SyncObject::Mutex(l) | SyncObject::RwLock(l) | SyncObject::AsyncMutex(l) => write!(f, "{}", l.kind().name()),
            SyncObject::Channel(_) => write!(f, "Channel"),
            SyncObject::Condvar(_) => write!(f, "Condvar"),
            SyncObject::Semaphore(_) => write!(f, "Semaphore"),
            SyncObject::Barrier(_) => write!(f, "Barrier"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::thread;

    fn int(n: i64) -> Value { Value::Int(n) }

    fn as_int(v: Value) -> i64 {
        match v { Value::Int(n) => n, other => panic!("not an int: {}", other.type_name()) }
    }

    #[test]
    fn a_cell_holds_what_it_was_made_with() {
        let c = AtomicCell::new(&int(-7)).unwrap();
        assert_eq!(as_int(c.load()), -7);
        assert_eq!(c.kind(), ScalarKind::Int);
    }

    #[test]
    fn only_integers_and_bools_can_be_held() {
        assert!(AtomicCell::new(&Value::Float(1.0)).is_err());
        assert!(AtomicCell::new(&Value::Null).is_err());
        assert!(AtomicCell::new(&Value::Bool(true)).is_ok());
        for v in [Value::I8(1), Value::I16(1), Value::I32(1), Value::U8(1), Value::U16(1), Value::U32(1), Value::UInt(1)] {
            assert!(AtomicCell::new(&v).is_ok(), "{}", v.type_name());
        }
    }

    #[test]
    fn store_swap_and_compare_exchange() {
        let c = AtomicCell::new(&int(1)).unwrap();
        c.store(&int(2)).unwrap();
        assert_eq!(as_int(c.swap(&int(3)).unwrap()), 2);
        assert!(!c.compare_exchange(&int(99), &int(4)).unwrap());
        assert_eq!(as_int(c.load()), 3);
        assert!(c.compare_exchange(&int(3), &int(4)).unwrap());
        assert_eq!(as_int(c.load()), 4);
    }

    #[test]
    fn a_value_of_another_kind_is_refused() {
        let c = AtomicCell::new(&int(1)).unwrap();
        assert!(c.store(&Value::U8(1)).is_err());
        assert!(c.swap(&Value::Bool(true)).is_err());
        assert!(c.compare_exchange(&int(1), &Value::U8(2)).is_err());
        assert!(c.fetch(AtomicOp::Add, &Value::I32(1)).is_err());
    }

    #[test]
    fn a_fetch_gives_the_value_before_and_wraps_at_the_width() {
        let c = AtomicCell::new(&int(10)).unwrap();
        assert_eq!(as_int(c.fetch(AtomicOp::Add, &int(5)).unwrap()), 10);
        assert_eq!(as_int(c.fetch(AtomicOp::Sub, &int(20)).unwrap()), 15);
        assert_eq!(as_int(c.load()), -5);

        let b = AtomicCell::new(&Value::U8(250)).unwrap();
        b.fetch(AtomicOp::Add, &Value::U8(10)).unwrap();
        assert!(matches!(b.load(), Value::U8(4)), "250 + 10 wraps at 8 bits");

        let s = AtomicCell::new(&Value::I8(127)).unwrap();
        s.fetch(AtomicOp::Add, &Value::I8(1)).unwrap();
        assert!(matches!(s.load(), Value::I8(-128)), "127 + 1 wraps to -128");
    }

    #[test]
    fn a_wrapped_value_is_compared_as_the_value_it_shows_for_every_width() {
        // (the largest value of the width, one, and the value it wraps to)
        let cases: Vec<(Value, Value, Value)> = vec![
            (Value::U8(u8::MAX),   Value::U8(1),   Value::U8(0)),
            (Value::U16(u16::MAX), Value::U16(1),  Value::U16(0)),
            (Value::U32(u32::MAX), Value::U32(1),  Value::U32(0)),
            (Value::UInt(u64::MAX), Value::UInt(1), Value::UInt(0)),
            (Value::I8(i8::MAX),   Value::I8(1),   Value::I8(i8::MIN)),
            (Value::I16(i16::MAX), Value::I16(1),  Value::I16(i16::MIN)),
            (Value::I32(i32::MAX), Value::I32(1),  Value::I32(i32::MIN)),
            (Value::Int(i64::MAX), Value::Int(1),  Value::Int(i64::MIN)),
        ];
        for (max, one, wrapped) in cases {
            let c = AtomicCell::new(&max).unwrap();
            c.fetch(AtomicOp::Add, &one).unwrap();
            assert!(c.load().equals(&wrapped), "{}: the largest value plus one shows as the smallest", max.type_name());
            assert!(
                c.compare_exchange(&wrapped, &one).unwrap(),
                "{}: the wrapped value is the value it shows when it is compared", max.type_name()
            );
            assert!(c.load().equals(&one), "{}: and the exchange happened", max.type_name());
        }
    }

    #[test]
    fn min_and_max_follow_the_signedness_of_the_type() {
        let signed = AtomicCell::new(&Value::I8(-1)).unwrap();
        signed.fetch(AtomicOp::Max, &Value::I8(1)).unwrap();
        assert!(matches!(signed.load(), Value::I8(1)));
        signed.fetch(AtomicOp::Min, &Value::I8(-5)).unwrap();
        assert!(matches!(signed.load(), Value::I8(-5)));

        let unsigned = AtomicCell::new(&Value::U8(255)).unwrap();
        unsigned.fetch(AtomicOp::Min, &Value::U8(1)).unwrap();
        assert!(matches!(unsigned.load(), Value::U8(1)), "255 is the larger of 255 and 1");
        unsigned.fetch(AtomicOp::Max, &Value::U8(200)).unwrap();
        assert!(matches!(unsigned.load(), Value::U8(200)));
    }

    #[test]
    fn bit_operations_work_on_integers_and_bools() {
        let n = AtomicCell::new(&int(0b1100)).unwrap();
        n.fetch(AtomicOp::And, &int(0b1010)).unwrap();
        assert_eq!(as_int(n.load()), 0b1000);
        n.fetch(AtomicOp::Or, &int(0b0001)).unwrap();
        assert_eq!(as_int(n.load()), 0b1001);
        n.fetch(AtomicOp::Xor, &int(0b1111)).unwrap();
        assert_eq!(as_int(n.load()), 0b0110);

        let b = AtomicCell::new(&Value::Bool(true)).unwrap();
        b.fetch(AtomicOp::And, &Value::Bool(false)).unwrap();
        assert!(matches!(b.load(), Value::Bool(false)));
        b.fetch(AtomicOp::Or, &Value::Bool(true)).unwrap();
        assert!(matches!(b.load(), Value::Bool(true)));
        b.fetch(AtomicOp::Xor, &Value::Bool(true)).unwrap();
        assert!(matches!(b.load(), Value::Bool(false)));
    }

    #[test]
    fn a_bool_has_no_arithmetic() {
        let b = AtomicCell::new(&Value::Bool(true)).unwrap();
        for op in [AtomicOp::Add, AtomicOp::Sub, AtomicOp::Min, AtomicOp::Max] {
            assert!(b.fetch(op, &Value::Bool(true)).is_err(), "{op:?}");
        }
    }

    #[test]
    fn the_method_names_map_to_the_operations() {
        assert_eq!(AtomicOp::from_method("fetch_add"), Some(AtomicOp::Add));
        assert_eq!(AtomicOp::from_method("fetch_max"), Some(AtomicOp::Max));
        assert_eq!(AtomicOp::from_method("load"), None);
    }

    #[test]
    fn many_threads_lose_no_increment() {
        let cell = Arc::new(AtomicCell::new(&int(0)).unwrap());
        let mut handles = Vec::new();
        for _ in 0..4 {
            let c = Arc::clone(&cell);
            handles.push(thread::spawn(move || {
                for _ in 0..1000 {
                    c.fetch(AtomicOp::Add, &int(1)).unwrap();
                }
            }));
        }
        for h in handles { h.join().unwrap(); }
        assert_eq!(as_int(cell.load()), 4000);
    }

    #[test]
    fn a_narrow_width_is_atomic_too() {
        let cell = Arc::new(AtomicCell::new(&Value::U8(0)).unwrap());
        let mut handles = Vec::new();
        for _ in 0..4 {
            let c = Arc::clone(&cell);
            handles.push(thread::spawn(move || {
                for _ in 0..1000 {
                    c.fetch(AtomicOp::Add, &Value::U8(1)).unwrap();
                }
            }));
        }
        for h in handles { h.join().unwrap(); }
        // 4000 increments, wrapping at 256: 4000 mod 256 = 160.
        assert!(matches!(cell.load(), Value::U8(160)));
    }
}
