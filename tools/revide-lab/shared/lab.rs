//! Same editor, input order, retained rows and native timestamps for every window.
use std::io::Write;
use std::sync::{Arc, Mutex, mpsc};

unsafe extern "C" {
    fn revide_lab_init();
    fn revide_lab_paint(seq: u64);
    fn revide_lab_time() -> f64;
    fn revide_lab_run(
        state: *mut std::ffi::c_void,
        next: extern "C" fn(*mut std::ffi::c_void) -> u8,
        publish: extern "C" fn(*mut std::ffi::c_void, u64, usize, usize, *const u8, usize),
    );
}

pub fn init() {
    unsafe { revide_lab_init() }
}

pub fn painted(seq: u64) {
    unsafe { revide_lab_paint(seq) }
}

#[derive(Clone)]
pub struct Run {
    pub col: usize,
    pub width: usize,
    pub text: String,
    pub fg: u32,
    pub bg: u32,
    pub bold: bool,
    pub italic: bool,
}

#[derive(Clone)]
pub struct Frame {
    pub seq: u64,
    pub rows: Vec<Vec<Run>>,
    pub cursor: (usize, usize),
}
// In the separate animation workload the editor produces 15 scroll rows/s.
// Translate the whole test grid by 1/8 cell at a time, centered within the
// vertical padding. The regular key-to-presentation run always uses zero.
const MOTION: u64 = 1_000_000;
impl Frame {
    pub fn offset(&self) -> f32 {
        if self.seq < MOTION {
            0.
        } else {
            (3.5 - (self.seq % 8) as f32) * 21. / 8.
        }
    }
}

type Output = Arc<Mutex<Option<Arc<Frame>>>>;

struct Worker {
    commands: mpsc::Receiver<u8>,
    output: Output,
    wake: Box<dyn Fn() + Send + Sync>,
    animation: bool,
    deadline: Option<std::time::Instant>,
}
#[derive(Clone)]
pub struct Lab {
    send: mpsc::Sender<u8>,
    output: Output,
}

impl Lab {
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (send, commands) = mpsc::channel();
        let output = Output::default();
        let mut worker = Worker {
            commands,
            output: output.clone(),
            wake: Box::new(wake),
            animation: std::env::var_os("LAB_ANIMATE").is_some(),
            deadline: None,
        };
        std::thread::Builder::new()
            .name("red-core".into())
            .stack_size(32 << 20)
            .spawn(move || unsafe {
                revide_lab_run(std::ptr::from_mut(&mut worker).cast(), next, publish)
            })
            .unwrap();
        Self { send, output }
    }
    pub fn send(&self, ch: char) {
        if matches!(ch, 'h' | 'l' | 'j' | 'k' | 'i' | 'a' | 'x') {
            std::io::stderr()
                .write_all(format!("K {ch} {:.9}\n", unsafe { revide_lab_time() }).as_bytes())
                .unwrap();
            self.send.send(ch as u8).unwrap();
        }
    }
    pub fn snapshot(&self) -> Option<Arc<Frame>> {
        self.output.lock().unwrap().clone()
    }
}

// The service only calls these synchronously on the worker thread.
extern "C" fn next(ptr: *mut std::ffi::c_void) -> u8 {
    unsafe { &*ptr.cast::<Worker>() }
        .commands
        .recv()
        .unwrap_or(0)
}

fn take<const N: usize>(bytes: &mut &[u8]) -> [u8; N] {
    let (first, tail) = bytes.split_at(N);
    *bytes = tail;
    first.try_into().unwrap()
}
fn num(bytes: &mut &[u8]) -> usize {
    u16::from_le_bytes(take(bytes)) as usize
}
extern "C" fn publish(
    ptr: *mut std::ffi::c_void,
    seq: u64,
    x: usize,
    y: usize,
    buf: *const u8,
    len: usize,
) {
    let worker = unsafe { &mut *ptr.cast::<Worker>() };
    let mut bytes = unsafe { std::slice::from_raw_parts(buf, len) };
    let mut lock = worker.output.lock().unwrap();
    let frame = Arc::make_mut(lock.get_or_insert_with(|| {
        Arc::new(Frame {
            seq,
            rows: vec![vec![]; 34],
            cursor: (x, y),
        })
    }));
    let animate = worker.animation && seq > 40;
    let tick = MOTION + (seq.saturating_sub(41)) * 8;
    frame.seq = if animate { tick } else { seq };
    frame.cursor = (x, y);
    while !bytes.is_empty() {
        let row = &mut frame.rows[num(&mut bytes)];
        row.clear();
        let mut col = 0;
        for _ in 0..num(&mut bytes) {
            let width = num(&mut bytes);
            let fg = u32::from_le_bytes(take(&mut bytes));
            let bg = u32::from_le_bytes(take(&mut bytes));
            let [flags] = take(&mut bytes);
            let n = num(&mut bytes);
            let (text, rest) = bytes.split_at(n);
            bytes = rest;
            row.push(Run {
                col,
                width,
                text: std::str::from_utf8(text).unwrap().to_owned(),
                fg,
                bg,
                bold: flags & 1 != 0,
                italic: flags & 2 != 0,
            });
            col += width;
        }
    }
    drop(lock);
    std::io::stderr()
        .write_all(format!("R {seq} {:.9}\n", unsafe { revide_lab_time() }).as_bytes())
        .unwrap();
    (worker.wake)();
    if animate {
        // Fixed 120 Hz producer, independent of the framework's draw cadence.
        // This separate throughput test deliberately paces the producer.
        let first = *worker.deadline.get_or_insert_with(std::time::Instant::now);
        for step in 1..=8 {
            let deadline =
                first + std::time::Duration::from_secs_f64(((seq - 41) * 8 + step) as f64 / 120.);
            std::thread::sleep(deadline.saturating_duration_since(std::time::Instant::now()));
            if step < 8 {
                let mut output = worker.output.lock().unwrap();
                Arc::make_mut(output.as_mut().unwrap()).seq = tick + step;
                drop(output);
                (worker.wake)();
            }
        }
    }
}
