//! 主页背景视频解码：通过 Windows Media Foundation Source Reader 流式读取本地
//! WebM（VP9）视频，逐帧转换成 GPUI 的 `RenderImage`，由后台线程解码、前台按最新
//! 帧刷新，避免把整段视频展开到内存。

use std::path::Path;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use gpui_kit::RenderImage;
use image::{Frame, ImageBuffer, Rgba};
use windows::core::PCWSTR;
use windows::Win32::Media::MediaFoundation::{
    IMFAttributes, IMFMediaBuffer, IMFMediaType, IMFSourceReader, IMFSample, MFCreateAttributes,
    MFCreateMediaType, MFCreateSourceReaderFromURL, MFMediaType_Video, MFStartup,
    MFVideoFormat_RGB32, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READER_ALL_STREAMS,
    MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM, MFSTARTUP_FULL,
    MF_VERSION,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

struct Control {
    stop: bool,
    playing: bool,
}

struct Shared {
    control: Mutex<Control>,
    wake: Condvar,
    failed: AtomicBool,
    version: AtomicU64,
    frame: Mutex<Option<Arc<RenderImage>>>,
}

impl Shared {
    fn wait_playing(&self) -> bool {
        let Ok(mut control) = self.control.lock() else {
            return false;
        };
        loop {
            if control.stop {
                return false;
            }
            if control.playing {
                return true;
            }
            let Ok(next) = self.wake.wait(control) else {
                return false;
            };
            control = next;
        }
    }

    fn sleep_interruptible(&self, duration: Duration) -> bool {
        let deadline = Instant::now() + duration;
        let Ok(mut control) = self.control.lock() else {
            return false;
        };
        loop {
            if control.stop {
                return false;
            }
            let now = Instant::now();
            if now >= deadline {
                return true;
            }
            if !control.playing {
                let Ok(next) = self.wake.wait(control) else {
                    return false;
                };
                control = next;
                continue;
            }
            let Ok((next, _)) = self.wake.wait_timeout(control, deadline - now) else {
                return false;
            };
            control = next;
        }
    }

    fn fail(&self) {
        self.failed.store(true, Ordering::Release);
    }
}

pub struct VideoHandle {
    shared: Arc<Shared>,
}

impl VideoHandle {
    pub fn spawn(path: &Path, playing: bool) -> Option<Self> {
        if !path.is_file() {
            return None;
        }
        let shared = Arc::new(Shared {
            control: Mutex::new(Control {
                stop: false,
                playing,
            }),
            wake: Condvar::new(),
            failed: AtomicBool::new(false),
            version: AtomicU64::new(0),
            frame: Mutex::new(None),
        });
        let thread_shared = shared.clone();
        let path = path.to_path_buf();
        thread::Builder::new()
            .name("citlali-video".to_owned())
            .spawn(move || {
                if !ensure_media_foundation() {
                    thread_shared.fail();
                    return;
                }
                let com_initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
                if run_decoder(&thread_shared, &path).is_err() {
                    thread_shared.fail();
                }
                if com_initialized {
                    unsafe { CoUninitialize() };
                }
            })
            .ok()?;
        Some(Self { shared })
    }

    pub fn set_playing(&self, playing: bool) {
        if let Ok(mut control) = self.shared.control.lock() {
            if control.playing != playing {
                control.playing = playing;
                if playing {
                    self.shared.wake.notify_all();
                }
            }
        }
    }

    pub fn is_failed(&self) -> bool {
        self.shared.failed.load(Ordering::Acquire)
    }

    /// 返回当前最新帧的版本号与图像；版本号变化时调用方再刷新界面。
    pub fn latest(&self) -> (u64, Option<Arc<RenderImage>>) {
        let version = self.shared.version.load(Ordering::Acquire);
        let frame = self
            .shared
            .frame
            .lock()
            .ok()
            .and_then(|guard| guard.clone());
        (version, frame)
    }
}

impl Drop for VideoHandle {
    fn drop(&mut self) {
        if let Ok(mut control) = self.shared.control.lock() {
            control.stop = true;
            control.playing = false;
        }
        self.shared.wake.notify_all();
    }
}

fn ensure_media_foundation() -> bool {
    static INITIALIZED: OnceLock<bool> = OnceLock::new();
    *INITIALIZED.get_or_init(|| unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL).is_ok() })
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn file_url(path: &Path) -> Option<String> {
    let absolute = std::fs::canonicalize(path).ok()?;
    let raw = absolute.to_string_lossy();
    let trimmed = raw.strip_prefix(r"\\?\").unwrap_or(&raw).replace('\\', "/");
    if trimmed.starts_with('/') {
        Some(format!("file://{trimmed}"))
    } else {
        Some(format!("file:///{trimmed}"))
    }
}

fn open_reader(path: &Path) -> Result<(IMFSourceReader, u32, u32, i32), ()> {
    let url = file_url(path).ok_or(())?;
    let url_w = wide(&url);
    unsafe {
        let mut attributes: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attributes, 2).map_err(|_| ())?;
        let attributes = attributes.ok_or(())?;
        let _ = attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1);
        let reader: IMFSourceReader =
            MFCreateSourceReaderFromURL(PCWSTR(url_w.as_ptr()), &attributes).map_err(|_| ())?;
        let video_stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        reader
            .SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)
            .map_err(|_| ())?;
        reader
            .SetStreamSelection(video_stream, true)
            .map_err(|_| ())?;
        let media_type: IMFMediaType = MFCreateMediaType().map_err(|_| ())?;
        media_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|_| ())?;
        media_type
            .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
            .map_err(|_| ())?;
        reader
            .SetCurrentMediaType(video_stream, None, &media_type)
            .map_err(|_| ())?;
        let actual = reader
            .GetCurrentMediaType(video_stream)
            .map_err(|_| ())?;
        let frame_size = actual.GetUINT64(&MF_MT_FRAME_SIZE).map_err(|_| ())?;
        let width = (frame_size >> 32) as u32;
        let height = (frame_size & 0xFFFF_FFFF) as u32;
        if width == 0 || height == 0 || width > 8192 || height > 8192 {
            return Err(());
        }
        let stride = actual
            .GetUINT32(&MF_MT_DEFAULT_STRIDE)
            .map(|value| value as i32)
            .unwrap_or(width as i32 * 4);
        Ok((reader, width, height, stride))
    }
}

fn copy_frame(
    sample: &IMFSample,
    width: u32,
    height: u32,
    stride: i32,
) -> Result<Vec<u8>, ()> {
    unsafe {
        let buffer: IMFMediaBuffer = sample.ConvertToContiguousBuffer().map_err(|_| ())?;
        let mut data: *mut u8 = null_mut();
        let mut max_length = 0u32;
        let mut current_length = 0u32;
        buffer
            .Lock(&mut data, Some(&mut max_length), Some(&mut current_length))
            .map_err(|_| ())?;
        if data.is_null() {
            let _ = buffer.Unlock();
            return Err(());
        }
        let width_usize = width as usize;
        let height_usize = height as usize;
        let row_bytes = width_usize * 4;
        let source_stride = stride.unsigned_abs() as usize;
        let row_pitch = source_stride.max(row_bytes);
        let available = max_length.max(current_length) as usize;
        if row_pitch.saturating_mul(height_usize) > available {
            let _ = buffer.Unlock();
            return Err(());
        }
        let bottom_up = stride < 0;
        let mut output = vec![0u8; row_bytes * height_usize];
        for y in 0..height_usize {
            let source_y = if bottom_up { height_usize - 1 - y } else { y };
            let source_offset = source_y * row_pitch;
            let source = std::slice::from_raw_parts(data.add(source_offset), row_bytes);
            let target = &mut output[y * row_bytes..(y + 1) * row_bytes];
            target.copy_from_slice(source);
            for pixel in target.chunks_exact_mut(4) {
                pixel[3] = 255;
            }
        }
        let _ = buffer.Unlock();
        Ok(output)
    }
}

fn to_render_image(width: u32, height: u32, bytes: Vec<u8>) -> Option<Arc<RenderImage>> {
    let buffer = ImageBuffer::<Rgba<u8>, Vec<u8>>::from_raw(width, height, bytes)?;
    Some(Arc::new(RenderImage::new([Frame::new(buffer)])))
}

fn run_decoder(shared: &Shared, path: &Path) -> Result<(), ()> {
    loop {
        if !shared.wait_playing() {
            return Ok(());
        }
        let (reader, width, height, stride) = open_reader(path)?;
        let video_stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        let mut previous_timestamp: Option<i64> = None;
        loop {
            if !shared.wait_playing() {
                return Ok(());
            }
            let mut flags = 0u32;
            let mut timestamp = 0i64;
            let mut sample: Option<IMFSample> = None;
            let mut actual_stream = 0u32;
            unsafe {
                reader
                    .ReadSample(
                        video_stream,
                        0,
                        Some(&mut actual_stream),
                        Some(&mut flags),
                        Some(&mut timestamp),
                        Some(&mut sample),
                    )
                    .map_err(|_| ())?;
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                // 本地文件到达结尾：短暂停留在最后一帧后从头重新打开循环播放。
                if !shared.sleep_interruptible(Duration::from_millis(80)) {
                    return Ok(());
                }
                break;
            }
            let Some(sample) = sample else {
                if !shared.sleep_interruptible(Duration::from_millis(4)) {
                    return Ok(());
                }
                continue;
            };
            let bytes = copy_frame(&sample, width, height, stride)?;
            let Some(image) = to_render_image(width, height, bytes) else {
                return Err(());
            };
            let delay = match previous_timestamp {
                Some(previous) if timestamp > previous => {
                    let ticks = (timestamp - previous).min(10_000_000) as u64;
                    Duration::from_nanos(ticks.saturating_mul(100))
                }
                _ => Duration::ZERO,
            };
            previous_timestamp = Some(timestamp);
            if !delay.is_zero() && !shared.sleep_interruptible(delay) {
                return Ok(());
            }
            if let Ok(mut frame) = shared.frame.lock() {
                *frame = Some(image);
            }
            shared.version.fetch_add(1, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_video_when_test_path_is_set() {
        let Some(path) = std::env::var_os("CITLALI_TEST_VIDEO") else {
            return;
        };
        let handle = VideoHandle::spawn(Path::new(&path), true).expect("spawn decoder");
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut last_version = 0u64;
        let mut frames = 0u32;
        while Instant::now() < deadline {
            let (version, frame) = handle.latest();
            if version > last_version {
                if let Some(image) = frame {
                    let size = image.size(0);
                    assert!(size.width.0 > 0 && size.height.0 > 0);
                    frames += 1;
                    last_version = version;
                    if frames >= 6 {
                        break;
                    }
                }
            }
            assert!(!handle.is_failed(), "video decode failed");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(frames > 0, "no decoded frames");
    }
}
