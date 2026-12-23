//! Media Foundation lists the tracks of a file in an order of its own: the sound
//! tracks of an MP4 come last one first. Names, and what the user picks, go by the
//! order in the file.

use std::path::Path;

use windows::Win32::Media::MediaFoundation::*;
use windows::core::{HSTRING, Interface};

/// The number each of a reader's streams has in the file, which grow in the order
/// of the file. Empty if they can't be told.
pub fn track_ids(reader: &IMFSourceReader) -> Vec<u32> {
    let ids = || -> windows::core::Result<Vec<u32>> {
        unsafe {
            let mut source = std::ptr::null_mut();
            let place = MF_SOURCE_READER_MEDIASOURCE.0 as u32;
            reader.GetServiceForStream(place, &windows::core::GUID::zeroed(), &IMFMediaSource::IID, &mut source)?;
            let streams = IMFMediaSource::from_raw(source).CreatePresentationDescriptor()?;
            (0..streams.GetStreamDescriptorCount()?)
                .map(|n| {
                    let (mut on, mut stream) = (Default::default(), None);
                    streams.GetStreamDescriptorByIndex(n, &mut on, &mut stream)?;
                    stream.ok_or_else(windows::core::Error::empty)?.GetStreamIdentifier()
                })
                .collect()
        }
    };
    ids().unwrap_or_default()
}

/// Puts streams, given by their place in Media Foundation's list, in the file's order.
pub fn sort_streams<T>(streams: &mut [T], ids: &[u32], place: impl Fn(&T) -> u32) {
    streams.sort_by_key(|stream| ids.get(place(stream) as usize).copied().unwrap_or(u32::MAX));
}

/// [`track_ids`] of a file.
#[allow(dead_code)] // Not needed everywhere this module is used.
pub fn track_ids_of(path: &Path) -> Vec<u32> {
    let reader = unsafe { MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), None) };
    reader.map(|reader| track_ids(&reader)).unwrap_or_default()
}
