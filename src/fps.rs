//! Real frame rate measurement.
//!
//! Windows only tells an application how often another process presents a
//! frame through Event Tracing for Windows. ToolJar opens a real time trace
//! session, enables the `Microsoft-Windows-DXGI` provider and counts the
//! `Present_Start` events of the selected process. This needs administrator
//! rights; without them the module stays idle and the caller falls back to the
//! frame rate of the ToolJar window.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// One measurement of the selected process.
#[derive(Clone, Copy, Debug, Default)]
pub struct FpsSample {
    /// Frames per second over the last poll window.
    pub fps: f32,
    /// Mean time between two presents, in milliseconds.
    pub frame_ms: f32,
    /// Presents counted since the session started.
    pub frames: u64,
}

#[derive(Clone, Copy, Default)]
struct Entry {
    count: u64,
    last_ts: i64,
    deltas: [f32; 24],
    index: usize,
    used: usize,
}

impl Entry {
    fn push(&mut self, timestamp: i64) {
        if self.last_ts != 0 && timestamp > self.last_ts {
            // The event timestamp is in 100 ns units.
            let delta = (timestamp - self.last_ts) as f32 / 10_000.0;
            if delta < 1000.0 {
                self.deltas[self.index] = delta;
                self.index = (self.index + 1) % self.deltas.len();
                self.used = (self.used + 1).min(self.deltas.len());
            }
        }
        self.last_ts = timestamp;
        self.count += 1;
    }

    fn mean_delta(&self) -> f32 {
        if self.used == 0 {
            return 0.0;
        }
        self.deltas[..self.used].iter().sum::<f32>() / self.used as f32
    }
}

#[derive(Default)]
struct State {
    entries: HashMap<u32, Entry>,
    target: Option<u32>,
    running: bool,
    error: Option<String>,
    last_poll: Option<Instant>,
    last_count: u64,
    fps: f32,
    session: u64,
    trace: u64,
}

/// Frame rate of the ToolJar window itself, measured once per frame.
struct SelfMeter {
    last: Option<Instant>,
    deltas: [f32; 60],
    index: usize,
    used: usize,
    frames: u64,
    last_poll: Option<Instant>,
    last_frames: u64,
    fps: f32,
}

impl Default for SelfMeter {
    fn default() -> Self {
        Self {
            last: None,
            deltas: [0.0; 60],
            index: 0,
            used: 0,
            frames: 0,
            last_poll: None,
            last_frames: 0,
            fps: 0.0,
        }
    }
}

fn self_meter() -> &'static Mutex<SelfMeter> {
    static METER: OnceLock<Mutex<SelfMeter>> = OnceLock::new();
    METER.get_or_init(|| Mutex::new(SelfMeter::default()))
}

/// Record one rendered frame. Call this from the egui update loop.
pub fn tick() {
    let mut meter = self_meter().lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    if let Some(previous) = meter.last {
        let delta = now.duration_since(previous).as_secs_f32() * 1000.0;
        let index = meter.index;
        meter.deltas[index] = delta;
        meter.index = (index + 1) % meter.deltas.len();
        meter.used = (meter.used + 1).min(meter.deltas.len());
    }
    meter.last = Some(now);
    meter.frames += 1;
}

/// Frame rate and frame time of the ToolJar window.
pub fn self_sample() -> FpsSample {
    let mut meter = self_meter().lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    match meter.last_poll {
        Some(at) if now.duration_since(at) >= Duration::from_millis(250) => {
            let elapsed = now.duration_since(at).as_secs_f32();
            meter.fps = (meter.frames - meter.last_frames) as f32 / elapsed.max(0.001);
            meter.last_frames = meter.frames;
            meter.last_poll = Some(now);
        }
        Some(_) => {}
        None => {
            meter.last_poll = Some(now);
            meter.last_frames = meter.frames;
        }
    }
    let frame_ms = if meter.used > 0 {
        meter.deltas[..meter.used].iter().sum::<f32>() / meter.used as f32
    } else {
        0.0
    };
    FpsSample { fps: meter.fps, frame_ms, frames: meter.frames }
}

fn state() -> &'static Mutex<State> {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(State::default()))
}

fn lock() -> std::sync::MutexGuard<'static, State> {
    state().lock().unwrap_or_else(|e| e.into_inner())
}

/// True when the trace session is running.
pub fn is_running() -> bool {
    lock().running
}

/// Process the measurement follows, `None` means every process.
pub fn target() -> Option<u32> {
    lock().target
}

/// Choose the process to follow. Changing the target restarts the averaging.
pub fn set_target(pid: Option<u32>) {
    let mut st = lock();
    if st.target != pid {
        st.target = pid;
        st.last_poll = None;
        st.last_count = 0;
        st.fps = 0.0;
    }
}

/// Latest measurement for the selected process.
pub fn sample() -> Option<FpsSample> {
    let mut st = lock();
    if !st.running {
        return None;
    }
    let (count, frame_ms) = match st.target {
        Some(pid) => st
            .entries
            .get(&pid)
            .map(|e| (e.count, e.mean_delta()))
            .unwrap_or((0, 0.0)),
        None => {
            let count = st.entries.values().map(|e| e.count).sum();
            let frames: u64 = st.entries.values().map(|e| e.used as u64).sum();
            let mean = if frames > 0 {
                st.entries.values().map(|e| e.mean_delta() * e.used as f32).sum::<f32>() / frames as f32
            } else {
                0.0
            };
            (count, mean)
        }
    };

    let now = Instant::now();
    match st.last_poll {
        Some(at) if now.duration_since(at) >= Duration::from_millis(250) => {
            let elapsed = now.duration_since(at).as_secs_f32();
            st.fps = (count.saturating_sub(st.last_count)) as f32 / elapsed.max(0.001);
            st.last_count = count;
            st.last_poll = Some(now);
        }
        Some(_) => {}
        None => {
            st.last_poll = Some(now);
            st.last_count = count;
        }
    }
    Some(FpsSample { fps: st.fps, frame_ms, frames: count })
}

/// Start the trace session. Requires administrator rights.
pub fn start() -> Result<(), String> {
    if !crate::dns::is_elevated() {
        return Err("measuring the frame rate of a game needs administrator rights".to_string());
    }
    imp::start()
}

/// Stop the trace session.
pub fn stop() {
    imp::stop();
}

#[cfg(windows)]
mod imp {
    use super::{lock, state, Entry};
    use std::sync::atomic::{AtomicBool, Ordering};

    use windows::core::{GUID, PCWSTR, PWSTR};
    use windows::Win32::System::Diagnostics::Etw::{
        CloseTrace, ControlTraceW, EnableTraceEx2, EVENT_CONTROL_CODE_ENABLE_PROVIDER, EVENT_RECORD,
        EVENT_TRACE_CONTROL_STOP, EVENT_TRACE_LOGFILEW, EVENT_TRACE_PROPERTIES, EVENT_TRACE_REAL_TIME_MODE,
        OpenTraceW, ProcessTrace, PROCESS_TRACE_MODE_EVENT_RECORD, PROCESS_TRACE_MODE_REAL_TIME, PROCESSTRACE_HANDLE,
        StartTraceW, TRACE_LEVEL_VERBOSE, WNODE_FLAG_TRACED_GUID,
    };

    const SESSION: &str = "ToolJarFps";
    /// Microsoft-Windows-DXGI
    const DXGI: GUID = GUID::from_u128(0xca11c036_0102_4a2d_a6ad_f03cfed5d3c9);
    /// `Present_Start` of `IDXGISwapChain::Present`.
    const PRESENT_START: u16 = 42;
    /// Analytic plus Events, the keywords the present events are written with.
    const KEYWORDS: u64 = 0x8000_0000_0000_0002;

    static STOPPING: AtomicBool = AtomicBool::new(false);

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe extern "system" fn on_event(record: *mut EVENT_RECORD) {
        if record.is_null() {
            return;
        }
        let record = &*record;
        if record.EventHeader.EventDescriptor.Id != PRESENT_START {
            return;
        }
        let pid = record.EventHeader.ProcessId;
        let timestamp = record.EventHeader.TimeStamp;
        if let Ok(mut st) = state().lock() {
            st.entries.entry(pid).or_insert_with(Entry::default).push(timestamp);
        }
    }

    pub fn start() -> Result<(), String> {
        let mut st = lock();
        if st.running {
            return Ok(());
        }
        st.error = None;
        st.entries.clear();
        st.last_poll = None;
        st.last_count = 0;
        st.fps = 0.0;
        STOPPING.store(false, Ordering::Relaxed);
        drop(st);

        let spawned = std::thread::Builder::new()
            .name("tooljar-fps".into())
            .spawn(|| unsafe { run() });
        match spawned {
            Ok(_) => Ok(()),
            Err(e) => {
                let mut st = lock();
                st.error = Some(format!("could not start the trace thread: {e}"));
                Err(st.error.clone().unwrap_or_default())
            }
        }
    }

    unsafe fn run() {
        let name = wide(SESSION);
        let properties_size = std::mem::size_of::<EVENT_TRACE_PROPERTIES>();
        let total = properties_size + name.len() * 2;
        let mut buffer = vec![0u8; total];
        let properties = buffer.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES;
        (*properties).Wnode.BufferSize = total as u32;
        (*properties).Wnode.Flags = WNODE_FLAG_TRACED_GUID;
        (*properties).Wnode.ClientContext = 1; // query performance counter
        (*properties).LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
        (*properties).BufferSize = 64;
        (*properties).MinimumBuffers = 4;
        (*properties).MaximumBuffers = 32;
        (*properties).FlushTimer = 1;
        (*properties).LoggerNameOffset = properties_size as u32;
        std::ptr::copy_nonoverlapping(
            name.as_ptr(),
            buffer.as_mut_ptr().add(properties_size) as *mut u16,
            name.len(),
        );

        let mut session = windows::Win32::System::Diagnostics::Etw::CONTROLTRACE_HANDLE::default();
        let mut status = StartTraceW(&mut session, PCWSTR(name.as_ptr()), properties);
        if status.0 == 183 {
            // Another copy of ToolJar left the session behind: stop it and retry.
            let _ = ControlTraceW(
                windows::Win32::System::Diagnostics::Etw::CONTROLTRACE_HANDLE::default(),
                PCWSTR(name.as_ptr()),
                properties,
                EVENT_TRACE_CONTROL_STOP,
            );
            status = StartTraceW(&mut session, PCWSTR(name.as_ptr()), properties);
        }
        if status.0 != 0 {
            let mut st = lock();
            st.running = false;
            st.error = Some(format!("could not start the trace session (error {})", status.0));
            return;
        }
        {
            let mut st = lock();
            st.session = session.Value;
            st.running = true;
        }

        let enabled = EnableTraceEx2(
            session,
            &DXGI,
            EVENT_CONTROL_CODE_ENABLE_PROVIDER.0,
            TRACE_LEVEL_VERBOSE as u8,
            KEYWORDS,
            0,
            0,
            None,
        );
        if enabled.0 != 0 {
            let mut st = lock();
            st.error = Some(format!("could not enable the DXGI provider (error {})", enabled.0));
            let _ = ControlTraceW(session, PCWSTR(name.as_ptr()), properties, EVENT_TRACE_CONTROL_STOP);
            st.running = false;
            st.session = 0;
            return;
        }

        let mut logfile = EVENT_TRACE_LOGFILEW::default();
        logfile.LoggerName = PWSTR(name.as_ptr() as *mut u16);
        logfile.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
        logfile.Anonymous2.EventRecordCallback = Some(on_event);
        let trace = OpenTraceW(&mut logfile);
        if trace.Value == 0 {
            let mut st = lock();
            st.error = Some("could not open the trace session".to_string());
            let _ = ControlTraceW(session, PCWSTR(name.as_ptr()), properties, EVENT_TRACE_CONTROL_STOP);
            st.running = false;
            st.session = 0;
            return;
        }
        {
            let mut st = lock();
            st.trace = trace.Value;
        }

        // Blocks until the session is stopped.
        let _ = ProcessTrace(&[trace], None, None);

        let mut st = lock();
        st.running = false;
        st.trace = 0;
        st.session = 0;
    }

    pub fn stop() {
        let (session, trace) = {
            let st = lock();
            if !st.running {
                return;
            }
            (st.session, st.trace)
        };
        STOPPING.store(true, Ordering::Relaxed);
        unsafe {
            // Closing the consumer unblocks ProcessTrace on the worker thread.
            if trace != 0 {
                let _ = CloseTrace(PROCESSTRACE_HANDLE { Value: trace });
            }
            if session != 0 {
                let name = wide(SESSION);
                let properties_size = std::mem::size_of::<EVENT_TRACE_PROPERTIES>();
                let total = properties_size + name.len() * 2;
                let mut buffer = vec![0u8; total];
                let properties = buffer.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES;
                (*properties).Wnode.BufferSize = total as u32;
                (*properties).Wnode.Flags = WNODE_FLAG_TRACED_GUID;
                (*properties).LoggerNameOffset = properties_size as u32;
                std::ptr::copy_nonoverlapping(
                    name.as_ptr(),
                    buffer.as_mut_ptr().add(properties_size) as *mut u16,
                    name.len(),
                );
                let _ = ControlTraceW(
                    windows::Win32::System::Diagnostics::Etw::CONTROLTRACE_HANDLE { Value: session },
                    PCWSTR(name.as_ptr()),
                    properties,
                    EVENT_TRACE_CONTROL_STOP,
                );
            }
        }
        let mut st = lock();
        st.running = false;
        st.session = 0;
        st.trace = 0;
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn start() -> Result<(), String> {
        Err("frame rate tracing is only available on Windows".to_string())
    }

    pub fn stop() {}
}
