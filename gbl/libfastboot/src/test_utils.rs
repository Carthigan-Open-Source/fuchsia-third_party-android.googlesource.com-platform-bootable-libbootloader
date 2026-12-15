// Copyright 2026, The Android Open Source Project
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Test fakes for code that uses the fastboot library.
//!
//! This file is built twice:
//!
//! * As the `test_utils` module of `libfastboot` under `cfg(test)`, for libfastboot's own tests.
//! * As the standalone test-only `fastboot_test_utils` crate, for downstream tests.
//!
//! Refer to libfastboot items as `fastboot::...` so the paths resolve in both builds.

// Inside libfastboot, `fastboot` is this crate. The standalone crate sets the `standalone` feature,
// and there `fastboot` is the libfastboot dependency.
#[cfg(not(feature = "standalone"))]
use crate as fastboot;

use core::{
    fmt::{Debug, Write},
    num::NonZeroU64,
};
use fastboot::{
    Error, FailSender, FastbootImplementation, InfoSender, OkaySender, TcpStream, Transport,
    UploadBuilder, Uploader, VarInfoSender, MAX_RESPONSE_SIZE,
};
use gbl_async::block_on;
use libutils::InfallibleCast;
use std::{
    collections::VecDeque,
    ffi::CString,
    io::Read,
    sync::{Mutex, MutexGuard},
};

/// A test implementation of `UploadBuilder` for unittesting `FastbootImplementation::upload()`.
///
/// The test uploader simply uploads to a user provided buffer.
pub struct TestUploadBuilder<'a>(pub &'a mut [u8]);

impl<'a> UploadBuilder for TestUploadBuilder<'a> {
    async fn initiate_upload(self, _: u32) -> Result<impl Uploader, Error> {
        Ok(TestUploader(0, self.0))
    }
}

impl<'a> InfoSender for TestUploadBuilder<'a> {
    async fn send_formatted_info<F: FnOnce(&mut dyn Write) -> core::fmt::Result>(
        &mut self,
        _: F,
    ) -> Result<(), Error> {
        // Not needed currently.
        Ok(())
    }
}

// (Bytes sent, upload buffer)
struct TestUploader<'a>(usize, &'a mut [u8]);

impl Uploader for TestUploader<'_> {
    async fn upload(&mut self, data: &[u8]) -> Result<(), Error> {
        self.1[self.0..][..data.len()].copy_from_slice(data);
        self.0 = self.0.checked_add(data.len()).expect("Upload size overflows usize");
        Ok(())
    }
}

/// A test implementation of [InfoSender], [OkaySender] and [FailSender].
#[derive(Default)]
pub struct TestResponder {
    /// Whether an OKAY has been sent.
    pub okay_sent: Mutex<bool>,
    /// INFO messages sent so far.
    pub info_messages: Mutex<Vec<String>>,
}

impl InfoSender for &TestResponder {
    async fn send_formatted_info<F: FnOnce(&mut dyn Write) -> core::fmt::Result>(
        &mut self,
        cb: F,
    ) -> Result<(), Error> {
        let mut msg: String = "".into();
        cb(&mut msg)?;
        self.info_messages.try_lock().unwrap().push(msg);
        Ok(())
    }
}

impl OkaySender for &TestResponder {
    async fn send_formatted_okay<F: FnOnce(&mut dyn Write) -> core::fmt::Result>(
        self,
        _: F,
    ) -> Result<(), Error> {
        *self.okay_sent.try_lock().unwrap() = true;
        Ok(())
    }
}

impl FailSender for &TestResponder {
    async fn send_formatted_fail<F: FnOnce(&mut dyn Write) -> core::fmt::Result>(
        self,
        _: F,
    ) -> Result<(), Error> {
        Ok(())
    }
}

/// `TestVarSender` implements `VarInfoSender`. It stores outputs in a vector of string.
pub struct TestVarSender(pub Vec<String>);

impl VarInfoSender for &mut TestVarSender {
    async fn send_var_info(
        &mut self,
        name: &str,
        args: impl IntoIterator<Item = &'_ str>,
        val: &str,
    ) -> Result<(), Error> {
        let args = [vec![name], args.into_iter().collect::<Vec<_>>()].concat();
        self.0.push(format!("{}: {}", args.join(":"), val));
        Ok(())
    }
}

/// Helper to test fastboot variable value.
pub fn check_var(
    fb: &mut impl FastbootImplementation<Error: Debug>,
    var: &str,
    args: &str,
    expected: &str,
) {
    let resp: TestResponder = Default::default();
    let args_c = if args.is_empty() {
        Vec::new()
    } else {
        args.split(':').map(|v| CString::new(v).unwrap()).collect::<Vec<_>>()
    };
    let args_c = args_c.iter().map(|v| v.as_c_str());
    let var_c = CString::new(var).unwrap();
    let mut out = vec![0u8; MAX_RESPONSE_SIZE];
    let val = block_on(fb.get_var_as_str(var_c.as_c_str(), args_c, &resp, &mut out[..])).unwrap();
    assert_eq!(val, expected, "var {}:{} = {} != {}", var, args, val, expected,);
}

/// Helper to test fastboot variable failure.
pub fn check_var_failure(
    fb: &mut impl FastbootImplementation<Error: Debug>,
    var: &str,
    args: &str,
) {
    let resp: TestResponder = Default::default();
    let args_c = if args.is_empty() {
        Vec::new()
    } else {
        args.split(':').map(|v| CString::new(v).unwrap()).collect::<Vec<_>>()
    };
    let args_c = args_c.iter().map(|v| v.as_c_str());
    let var_c = CString::new(var).unwrap();
    let mut out = vec![0u8; MAX_RESPONSE_SIZE];
    let res = block_on(fb.get_var_as_str(var_c.as_c_str(), args_c, &resp, &mut out[..]));
    assert!(res.is_err(), "var {var}:{args} = {res:?}, expected an error");
}

/// A helper to set the download content.
pub fn set_download(fb: &mut impl FastbootImplementation<Error: Debug>, data: &[u8]) {
    block_on(fb.set_download(data)).unwrap()
}

/// A helper for fetching a partition from a [FastbootImplementation].
pub fn fetch<F: FastbootImplementation, EOff: Debug, ESz: Debug>(
    fb: &mut F,
    part: impl AsRef<str>,
    off: impl TryInto<u64, Error = EOff>,
    size: impl TryInto<u32, Error = ESz>,
) -> Result<Vec<u8>, F::Error> {
    let off = off.try_into().unwrap();
    let size = size.try_into().unwrap();
    let mut upload_out = vec![0u8; usize::try_from(size).unwrap()];
    let test_uploader = TestUploadBuilder(&mut upload_out[..]);
    block_on(fb.fetch(part.as_ref(), off, size, test_uploader))?;
    Ok(upload_out)
}

/// Generates a length prefixed byte sequence.
fn length_prefixed(data: &[u8]) -> Vec<u8> {
    let len: u64 = data.len().cast();
    [&len.to_be_bytes()[..], data].concat()
}

/// State behind a [SharedTestListener].
#[derive(Default)]
pub struct TestListener<'a> {
    transport_in_queue: VecDeque<Result<VecDeque<u8>, Error>>,
    transport_out_queue: VecDeque<Vec<u8>>,
    /// Optional closure for injecting send errors.
    pub transport_out_err: Option<&'a mut dyn FnMut(&[u8]) -> Result<(), Error>>,

    /// Pending TCP input bytes.
    pub tcp_in_queue: VecDeque<u8>,
    tcp_out_queue: VecDeque<u8>,
    /// Size of each TCP `write_exact()` call.
    tcp_writes: Vec<usize>,
}

/// A fake fastboot [Transport] and [TcpStream].
///
/// Both traits are implemented for `&SharedTestListener`, so one listener can be shared by
/// several users, and for `SharedTestListener` itself, for tests that only need one user.
#[derive(Default)]
pub struct SharedTestListener<'a>(Mutex<TestListener<'a>>);

impl<'a> SharedTestListener<'a> {
    /// Locks the listener
    pub fn lock(&self) -> MutexGuard<'_, TestListener<'a>> {
        self.0.try_lock().unwrap()
    }

    /// Adds packet to Transport input
    pub fn add_transport_input(&self, packet: &[u8]) {
        self.lock().transport_in_queue.push_back(Ok(packet.to_vec().into()));
    }

    /// Adds an error to Transport input
    pub fn add_transport_err(&self, err: Error) {
        self.lock().transport_in_queue.push_back(Err(err));
    }

    /// Returns whether there is pending Transport input.
    pub fn has_transport_input(&self) -> bool {
        !self.lock().transport_in_queue.is_empty()
    }

    /// Adds bytes to input stream.
    pub fn add_tcp_input(&self, data: &[u8]) {
        self.lock().tcp_in_queue.append(&mut data.to_vec().into());
    }

    /// Adds a length pre-fixed bytes stream.
    pub fn add_tcp_length_prefixed_input(&self, data: &[u8]) {
        self.add_tcp_input(&length_prefixed(data));
    }

    /// Returns whether there is pending TCP input.
    pub fn has_tcp_input(&self) -> bool {
        !self.lock().tcp_in_queue.is_empty()
    }

    /// Gets a copy of `Self::transport_out_queue`.
    pub fn transport_out_queue(&self) -> VecDeque<Vec<u8>> {
        self.lock().transport_out_queue.clone()
    }

    /// Gets a copy of `Self::tcp_out_queue`.
    pub fn tcp_out_queue(&self) -> VecDeque<u8> {
        self.lock().tcp_out_queue.clone()
    }

    /// Gets the size of each TCP `write_exact()` call so far.
    pub fn tcp_writes(&self) -> Vec<usize> {
        self.lock().tcp_writes.clone()
    }

    /// A helper for decoding Transport output packets as a string
    pub fn dump_transport_out_queue(&self) -> String {
        let mut res = String::from("");
        for (i, v) in self.lock().transport_out_queue.iter().enumerate() {
            let v = match v.len() <= MAX_RESPONSE_SIZE {
                true => {
                    format!("b{:?}", String::from_utf8(v.clone()).unwrap_or(format!("{:?}", v)))
                }
                _ => format!("(packet #{i}, {} bytes)", v.len()),
            };
            res += format!("{v},\n").as_str();
        }
        res
    }

    /// A helper for decoding TCP output data as a string
    pub fn dump_tcp_out_queue(&self) -> String {
        let mut data = self.lock();
        let mut v;
        let (_, mut remains) = data.tcp_out_queue.make_contiguous().split_at(4);
        let mut res = String::from("");
        while !remains.is_empty() {
            // Parses length-prefixed payload.
            let (len, rest) = remains.split_first_chunk::<{ size_of::<u64>() }>().unwrap();
            (v, remains) = rest.split_at(u64::from_be_bytes(*len).try_into().unwrap());
            let s = String::from_utf8(v.to_vec()).unwrap_or(format!("{:?}", v));
            res += format!("b{:?},\n", s).as_str();
        }
        res
    }
}

impl Transport for &SharedTestListener<'_> {
    async fn receive(&mut self, out: &mut [u8]) -> Result<(usize, usize), Error> {
        let mut listener = self.lock();
        match listener.transport_in_queue.pop_front() {
            Some(Ok(mut v)) => {
                let (sz, rem) = v.read(out).map(|s| (s, v.len())).unwrap();
                if rem > 0 {
                    listener.transport_in_queue.push_front(Ok(v));
                }
                Ok((sz, rem))
            }
            Some(Err(e)) => Err(e),
            _ => Err(Error::Other(Some("No more data"))),
        }
    }

    async fn send_packet(&mut self, packet: &[u8]) -> Result<(), Error> {
        let mut listener = self.lock();
        listener.transport_out_err.as_mut().map(|f| f(packet)).unwrap_or(Ok(()))?;
        listener.transport_out_queue.push_back(packet.into());
        Ok(())
    }
}

impl Transport for SharedTestListener<'_> {
    async fn receive(&mut self, out: &mut [u8]) -> Result<(usize, usize), Error> {
        (&*self).receive(out).await
    }

    async fn send_packet(&mut self, packet: &[u8]) -> Result<(), Error> {
        (&*self).send_packet(packet).await
    }
}

impl TcpStream for &SharedTestListener<'_> {
    async fn read(&mut self, out: &mut [u8]) -> Result<usize, Error> {
        match self.lock().tcp_in_queue.read(out).unwrap() {
            0 => Err(Error::Other(Some("No more data"))),
            v => Ok(v),
        }
    }

    async fn write_exact(&mut self, data: &[u8]) -> Result<(), Error> {
        let mut listener = self.lock();
        listener.tcp_out_queue.append(&mut data.to_vec().into());
        listener.tcp_writes.push(data.len());
        Ok(())
    }
}

impl TcpStream for SharedTestListener<'_> {
    async fn read(&mut self, out: &mut [u8]) -> Result<usize, Error> {
        (&*self).read(out).await
    }

    async fn write_exact(&mut self, data: &[u8]) -> Result<(), Error> {
        (&*self).write_exact(data).await
    }
}

/// A helper to make an expected stream of Transport output.
pub fn make_expected_transport_out(data: &[&[u8]]) -> VecDeque<Vec<u8>> {
    VecDeque::from(data.iter().map(|v| v.to_vec()).collect::<Vec<_>>())
}

/// A helper to make an expected stream of TCP output.
pub fn make_expected_tcp_out(data: &[&[u8]]) -> VecDeque<u8> {
    let mut res = VecDeque::<u8>::from(b"FB01".to_vec());
    for v in data.iter() {
        res.append(&mut length_prefixed(v).into());
    }
    res
}

/// `MAX_SYNC_WRITE_SLICE` reported by [SlicedTestListener].
pub const TEST_SLICE_256K: Option<NonZeroU64> = NonZeroU64::new(256 * 1024);

/// Wrapper around [SharedTestListener] reporting a 256 KiB `MAX_SYNC_WRITE_SLICE` on both
/// [Transport] and [TcpStream].
pub struct SlicedTestListener<'a, 'b>(pub &'a SharedTestListener<'b>);

impl Transport for SlicedTestListener<'_, '_> {
    const MAX_SYNC_WRITE_SLICE: Option<NonZeroU64> = TEST_SLICE_256K;

    async fn receive(&mut self, out: &mut [u8]) -> Result<(usize, usize), Error> {
        (&*self.0).receive(out).await
    }

    async fn send_packet(&mut self, packet: &[u8]) -> Result<(), Error> {
        (&*self.0).send_packet(packet).await
    }
}

impl TcpStream for SlicedTestListener<'_, '_> {
    const MAX_SYNC_WRITE_SLICE: Option<NonZeroU64> = TEST_SLICE_256K;

    async fn read(&mut self, out: &mut [u8]) -> Result<usize, Error> {
        (&*self.0).read(out).await
    }

    async fn write_exact(&mut self, data: &[u8]) -> Result<(), Error> {
        (&*self.0).write_exact(data).await
    }
}
