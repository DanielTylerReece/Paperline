// SPDX-License-Identifier: AGPL-3.0-or-later
//! Thumbnail requests from `ThumbnailProvider` (C++) to the background pool (Task E5).
#[cxx_qt::bridge]
mod ffi {
    unsafe extern "C++" {
        include!("paperline/thumb_sink.h");
        /// Completed once from a worker thread.
        #[namespace = "paperline"]
        type ThumbSink;
        /// Hands over the thumbnail (RGBA8, `width` x `height`).
        #[allow(
            dead_code,
            reason = "Task E5 delivers thumbnails; the E1 stub only fails"
        )]
        fn deliver(self: &ThumbSink, width: u32, height: u32, rgba: &[u8]);
        /// Reports why no thumbnail came.
        fn fail(self: &ThumbSink, reason: &str);
    }
    #[namespace = "paperline::bridge"]
    extern "Rust" {
        /// `id` is the part of `image://thumb/<id>` after the provider name (E5's grammar).
        fn thumb_request(id: &str, width: u32, sink: SharedPtr<ThumbSink>);
    }
    impl SharedPtr<ThumbSink> {}
}

// SAFETY: ThumbSink's two methods are documented thread-safe (thumb_sink.h); the C++ implementation
// (app/src/thumbprovider.cpp) guards its state with a mutex.
unsafe impl Send for ffi::ThumbSink {}
// SAFETY: as above.
unsafe impl Sync for ffi::ThumbSink {}

fn thumb_request(_id: &str, _width: u32, sink: cxx::SharedPtr<ffi::ThumbSink>) {
    if let Some(sink) = sink.as_ref() {
        sink.fail("thumbnails arrive with Task E5");
    }
}
