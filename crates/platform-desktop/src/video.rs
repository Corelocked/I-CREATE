//! Videos through Media Foundation, which is part of Windows.

use app_shell::{VideoPlan, VideoWriter};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::core::{GUID, HSTRING};

pub fn create(plan: &VideoPlan) -> Result<Box<dyn VideoWriter>, String> {
    let writer = Writer::new(plan).map_err(|e| e.message())?;
    Ok(Box::new(writer))
}

struct Writer {
    sink: IMFSinkWriter,
    stream: u32,
    pictures: i64,
    rate: i64,
    // Last, so that it outlives the others.
    _system: System,
}

/// Has to exist while anything here is used.
struct System;

impl System {
    fn start() -> windows::core::Result<Self> {
        // SAFETY: Each successful call is undone once, on the same thread, in `drop`.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            if let Err(e) = MFStartup(MF_VERSION, MFSTARTUP_LITE) {
                CoUninitialize();
                return Err(e);
            }
        }
        Ok(Self)
    }
}

impl Drop for System {
    fn drop(&mut self) {
        // SAFETY: See `start`.
        unsafe {
            let _ = MFShutdown();
            CoUninitialize();
        }
    }
}

fn pair(high: u32, low: u32) -> u64 {
    (high as u64) << 32 | low as u64
}

fn media_type(plan: &VideoPlan, format: &GUID) -> windows::core::Result<IMFMediaType> {
    // SAFETY: Plain calls on an object that was just created.
    unsafe {
        let kind = MFCreateMediaType()?;
        kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        kind.SetGUID(&MF_MT_SUBTYPE, format)?;
        kind.SetUINT64(&MF_MT_FRAME_SIZE, pair(plan.width, plan.height))?;
        kind.SetUINT64(&MF_MT_FRAME_RATE, pair(plan.rate, 1))?;
        kind.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
        let numbers = [
            (MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0),
            (MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0),
            (MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0),
            (MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0),
            (MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0),
        ];
        for (key, value) in numbers {
            kind.SetUINT32(&key, value as u32)?;
        }
        Ok(kind)
    }
}

impl Writer {
    fn new(plan: &VideoPlan) -> windows::core::Result<Self> {
        let system = System::start()?;
        let path = HSTRING::from(plan.path.as_path());
        // SAFETY: Everything passed here lives until the calls return.
        unsafe {
            let sink = MFCreateSinkWriterFromURL(&path, None, None)?;
            let output = media_type(plan, &MFVideoFormat_H264)?;
            output.SetUINT32(&MF_MT_AVG_BITRATE, plan.bits_per_second)?;
            let stream = sink.AddStream(&output)?;
            let input = media_type(plan, &MFVideoFormat_NV12)?;
            input.SetUINT32(&MF_MT_DEFAULT_STRIDE, plan.width)?;
            sink.SetInputMediaType(stream, &input, None)?;
            sink.BeginWriting()?;
            Ok(Self {
                sink,
                stream,
                pictures: 0,
                rate: plan.rate as i64,
                _system: system,
            })
        }
    }

    fn write(&mut self, nv12: &[u8]) -> windows::core::Result<()> {
        // In units of 100 ns, without adding up rounding errors.
        let time = |picture: i64| picture * 10_000_000 / self.rate;
        let (start, end) = (time(self.pictures), time(self.pictures + 1));
        // SAFETY: The buffer is locked while it is written to, and has the size of the picture.
        unsafe {
            let buffer = MFCreateMemoryBuffer(nv12.len() as u32)?;
            let mut place = std::ptr::null_mut();
            buffer.Lock(&mut place, None, None)?;
            std::ptr::copy_nonoverlapping(nv12.as_ptr(), place, nv12.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(nv12.len() as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(start)?;
            sample.SetSampleDuration(end - start)?;
            self.sink.WriteSample(self.stream, &sample)?;
        }
        self.pictures += 1;
        Ok(())
    }
}

impl VideoWriter for Writer {
    fn picture(&mut self, nv12: &[u8]) -> Result<(), String> {
        self.write(nv12).map_err(|e| e.message())
    }

    fn finish(self: Box<Self>) -> Result<(), String> {
        // SAFETY: Nothing is written afterwards, as this takes the writer.
        unsafe { self.sink.Finalize() }.map_err(|e| e.message())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads the video back with the decoder of the system.
    #[test]
    fn videos_can_be_played() {
        let name = format!("i-create-{}-video.mp4", std::process::id());
        let path = std::env::temp_dir().join(name);
        let plan = VideoPlan {
            path: path.clone(),
            width: 640,
            height: 368,
            rate: 30,
            bits_per_second: 2_000_000,
        };
        let light = |picture: usize| 40 + picture * 4;
        let mut writer = create(&plan).unwrap();
        for i in 0..45 {
            let mut nv12 = vec![light(i) as u8; 640 * 368];
            nv12.extend([90, 160].repeat(320 * 184));
            writer.picture(&nv12).unwrap();
        }
        writer.finish().unwrap();
        let _system = System::start().unwrap();
        // SAFETY: Plain calls on objects created here, and the buffer is locked while read.
        unsafe {
            let file = HSTRING::from(path.as_path());
            let reader = MFCreateSourceReaderFromURL(&file, None).unwrap();
            let first = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
            let kind = MFCreateMediaType().unwrap();
            kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).unwrap();
            kind.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12).unwrap();
            reader.SetCurrentMediaType(first, None, &kind).unwrap();
            let native = reader.GetNativeMediaType(first, 0).unwrap();
            assert_eq!(native.GetUINT64(&MF_MT_FRAME_SIZE).unwrap(), pair(640, 368));
            let mut count = 0;
            loop {
                let (mut flags, mut time, mut sample) = (0, 0, None);
                reader
                    .ReadSample(
                        first,
                        0,
                        None,
                        Some(&mut flags),
                        Some(&mut time),
                        Some(&mut sample),
                    )
                    .unwrap();
                if let Some(sample) = sample {
                    let buffer = sample.ConvertToContiguousBuffer().unwrap();
                    let mut place = std::ptr::null_mut();
                    buffer.Lock(&mut place, None, None).unwrap();
                    let value = *place.add(640 * 100 + 300) as i32;
                    buffer.Unlock().unwrap();
                    assert!((value - light(count) as i32).abs() < 6, "{count}: {value}");
                    assert!((time - count as i64 * 10_000_000 / 30).abs() < 10_000);
                    count += 1;
                }
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    break;
                }
            }
            assert_eq!(count, 45);
        }
        std::fs::remove_file(path).unwrap();
    }
}
