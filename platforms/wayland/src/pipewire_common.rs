//! Shared PipeWire video format negotiation and frame buffer extraction helpers.

use anyhow::{Context, Result, anyhow};
use pipewire as pw;
use pw::spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use pw::spa::param::format_utils::parse_format;
use pw::spa::param::video::{VideoFormat, VideoInfoRaw};
use pw::spa::pod::Pod;
use pw::spa::pod::serialize::PodSerializer;

use platform_desktop_common::screen_frame::{PixelFormat, RawFrame};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StreamVideoFormat {
    pub width: u32,
    pub height: u32,
    pub pixel_format: PixelFormat,
}

pub(crate) fn parse_raw_video_format(param: &Pod) -> Option<StreamVideoFormat> {
    let (media_type, media_subtype) = parse_format(param).ok()?;
    if media_type != MediaType::Video || media_subtype != MediaSubtype::Raw {
        return None;
    }

    let mut info = VideoInfoRaw::new();
    if info.parse(param).is_err() {
        return None;
    }

    let pixel_format = match info.format() {
        VideoFormat::BGRx => PixelFormat::Bgrx,
        VideoFormat::BGRA => PixelFormat::Bgra,
        VideoFormat::RGBx => PixelFormat::Rgbx,
        VideoFormat::RGBA => PixelFormat::Rgba,
        _ => return None,
    };

    let size = info.size();
    Some(StreamVideoFormat {
        width: size.width,
        height: size.height,
        pixel_format,
    })
}

pub(crate) fn build_enum_format_pod(buf: &mut Vec<u8>) -> Result<&Pod> {
    let obj = pw::spa::pod::object!(
        pw::spa::utils::SpaTypes::ObjectParamFormat,
        pw::spa::param::ParamType::EnumFormat,
        pw::spa::pod::property!(FormatProperties::MediaType, Id, MediaType::Video),
        pw::spa::pod::property!(FormatProperties::MediaSubtype, Id, MediaSubtype::Raw),
        pw::spa::pod::property!(
            FormatProperties::VideoFormat,
            Choice,
            Enum,
            Id,
            VideoFormat::BGRx,
            VideoFormat::BGRx,
            VideoFormat::BGRA,
            VideoFormat::RGBx,
            VideoFormat::RGBA
        ),
        pw::spa::pod::property!(
            FormatProperties::VideoSize,
            Choice,
            Range,
            Rectangle,
            pw::spa::utils::Rectangle {
                width: 1920,
                height: 1080,
            },
            pw::spa::utils::Rectangle {
                width: 1,
                height: 1,
            },
            pw::spa::utils::Rectangle {
                width: 8192,
                height: 8192,
            }
        ),
        pw::spa::pod::property!(
            FormatProperties::VideoFramerate,
            Choice,
            Range,
            Fraction,
            pw::spa::utils::Fraction { num: 15, denom: 1 },
            pw::spa::utils::Fraction { num: 0, denom: 1 },
            pw::spa::utils::Fraction { num: 60, denom: 1 }
        ),
    );

    let cursor = std::io::Cursor::new(buf);
    let (cursor, _) = PodSerializer::serialize(cursor, &pw::spa::pod::Value::Object(obj))
        .map_err(|err| anyhow!("failed to serialize PipeWire EnumFormat pod: {err:?}"))?;
    let bytes = cursor.into_inner();
    Pod::from_bytes(bytes).context("serialized PipeWire EnumFormat pod is invalid")
}

pub(crate) fn build_buffers_param_pod(buf: &mut Vec<u8>) -> Result<&Pod> {
    let mask = ((1u32 << pw::spa::sys::SPA_DATA_MemFd)
        | (1u32 << pw::spa::sys::SPA_DATA_MemPtr)) as i32;

    let obj = pw::spa::pod::Object {
        type_: pw::spa::utils::SpaTypes::ObjectParamBuffers.as_raw(),
        id: pw::spa::param::ParamType::Buffers.as_raw(),
        properties: vec![pw::spa::pod::Property::new(
            pw::spa::sys::SPA_PARAM_BUFFERS_dataType,
            pw::spa::pod::Value::Choice(pw::spa::pod::ChoiceValue::Int(
                pw::spa::utils::Choice(
                    pw::spa::utils::ChoiceFlags::empty(),
                    pw::spa::utils::ChoiceEnum::Flags {
                        default: mask,
                        flags: vec![mask],
                    },
                ),
            )),
        )],
    };

    let cursor = std::io::Cursor::new(buf);
    let (cursor, _) = PodSerializer::serialize(cursor, &pw::spa::pod::Value::Object(obj))
        .map_err(|err| anyhow!("failed to serialize PipeWire Buffers pod: {err:?}"))?;
    let bytes = cursor.into_inner();
    Pod::from_bytes(bytes).context("serialized PipeWire Buffers pod is invalid")
}

pub(crate) fn validate_frame_slice(
    width: u32,
    height: u32,
    raw_stride: i32,
    offset: usize,
    size: usize,
    buf_len: usize,
    corrupted: bool,
) -> Option<(usize, usize)> {
    if corrupted || width == 0 || height == 0 || size == 0 {
        return None;
    }

    let end = offset.checked_add(size)?;
    if end > buf_len {
        return None;
    }

    let row_bytes = (width as usize).checked_mul(4)?;
    let stride = if raw_stride > 0 {
        raw_stride as usize
    } else {
        row_bytes
    };
    if stride < row_bytes {
        return None;
    }

    let min_bytes = (height as usize)
        .checked_sub(1)?
        .checked_mul(stride)?
        .checked_add(row_bytes)?;
    if size < min_bytes {
        return None;
    }

    Some((end, stride))
}

pub(crate) fn extract_raw_frame(
    buffer: &mut pw::buffer::Buffer,
    fmt: StreamVideoFormat,
) -> Option<RawFrame> {
    let datas = buffer.datas_mut();
    let plane = datas.first_mut()?;
    let chunk = plane.chunk();
    let corrupted = chunk
        .flags()
        .contains(pw::spa::buffer::ChunkFlags::CORRUPTED);
    let offset = chunk.offset() as usize;
    let size = chunk.size() as usize;
    let raw_stride = chunk.stride();

    let raw_bytes = plane.data()?;
    let (end, stride) = validate_frame_slice(
        fmt.width,
        fmt.height,
        raw_stride,
        offset,
        size,
        raw_bytes.len(),
        corrupted,
    )?;

    Some(RawFrame {
        width: fmt.width,
        height: fmt.height,
        stride,
        format: fmt.pixel_format,
        data: raw_bytes[offset..end].to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pw::spa::pod::deserialize::PodDeserializer;

    #[test]
    fn build_enum_format_pod_serializes_valid_pod() {
        let mut buf = Vec::new();
        let pod = build_enum_format_pod(&mut buf).expect("EnumFormat pod should serialize");
        assert!(!pod.as_bytes().is_empty());
        assert_eq!(pod.type_(), pw::spa::utils::SpaTypes::Object);
    }

    #[test]
    fn build_buffers_param_pod_has_buffers_id_and_type() {
        let mut buf = Vec::new();
        let pod = build_buffers_param_pod(&mut buf).expect("Buffers pod should serialize");
        assert!(!pod.as_bytes().is_empty());

        let (_, val) = PodDeserializer::deserialize_any_from(pod.as_bytes())
            .expect("Buffers pod should deserialize");
        let pw::spa::pod::Value::Object(obj) = val else {
            panic!("expected Object pod");
        };
        assert_eq!(
            obj.type_,
            pw::spa::utils::SpaTypes::ObjectParamBuffers.as_raw()
        );
        assert_eq!(obj.id, pw::spa::param::ParamType::Buffers.as_raw());
    }

    #[test]
    fn validate_frame_slice_covers_bounds_and_corruption() {
        // Exact stride: 4x2 => row_bytes=16, min_bytes=32
        assert_eq!(validate_frame_slice(4, 2, 16, 0, 32, 32, false), Some((32, 16)));
        assert_eq!(validate_frame_slice(4, 2, 0, 8, 32, 40, false), Some((40, 16)));

        // Padded stride: 4x2, stride=24 => min_bytes=1*24+16=40
        assert_eq!(validate_frame_slice(4, 2, 24, 0, 40, 48, false), Some((40, 24)));
        assert_eq!(validate_frame_slice(4, 2, 24, 0, 39, 48, false), None);

        // Corrupted flag rejected
        assert_eq!(validate_frame_slice(4, 2, 16, 0, 32, 32, true), None);

        // Zero width / height rejected
        assert_eq!(validate_frame_slice(0, 2, 0, 0, 32, 32, false), None);
        assert_eq!(validate_frame_slice(4, 0, 16, 0, 32, 32, false), None);

        // Stride smaller than width * 4 rejected
        assert_eq!(validate_frame_slice(4, 2, 12, 0, 32, 32, false), None);

        // Size smaller than min_bytes rejected
        assert_eq!(validate_frame_slice(4, 2, 16, 0, 31, 32, false), None);
        assert_eq!(validate_frame_slice(4, 2, 16, 0, 0, 32, false), None);

        // offset + size > buf_len rejected
        assert_eq!(validate_frame_slice(4, 2, 16, 10, 32, 40, false), None);
    }
}
