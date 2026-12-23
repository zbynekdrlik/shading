//! The browser's WebCodecs. web-sys has them only behind an unstable build flag, and the page needs
//! few of them.

use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    pub type VideoDecoder;

    #[wasm_bindgen(constructor, catch)]
    pub fn new(init: &JsValue) -> Result<VideoDecoder, JsValue>;

    #[wasm_bindgen(static_method_of = VideoDecoder, js_name = isConfigSupported, catch)]
    pub fn is_config_supported(config: &JsValue) -> Result<js_sys::Promise, JsValue>;

    #[wasm_bindgen(method, catch)]
    pub fn configure(this: &VideoDecoder, config: &JsValue) -> Result<(), JsValue>;

    #[wasm_bindgen(method, catch)]
    pub fn decode(this: &VideoDecoder, chunk: &EncodedVideoChunk) -> Result<(), JsValue>;

    /// Makes it give back all it has; the next chunk has to be a key picture. The promise fails when it
    /// is closed before that.
    #[wasm_bindgen(method, catch)]
    pub fn flush(this: &VideoDecoder) -> Result<js_sys::Promise, JsValue>;

    /// Fails on one that is closed already, as after an error.
    #[wasm_bindgen(method, catch)]
    pub fn close(this: &VideoDecoder) -> Result<(), JsValue>;

    pub type EncodedVideoChunk;

    #[wasm_bindgen(constructor, catch)]
    pub fn new(init: &JsValue) -> Result<EncodedVideoChunk, JsValue>;

    pub type VideoFrame;

    #[wasm_bindgen(method, getter)]
    pub fn timestamp(this: &VideoFrame) -> f64;

    #[wasm_bindgen(method, getter, js_name = displayWidth)]
    pub fn display_width(this: &VideoFrame) -> u32;

    #[wasm_bindgen(method, getter, js_name = displayHeight)]
    pub fn display_height(this: &VideoFrame) -> u32;

    /// Gives the picture's memory back; a decoder has few of them.
    #[wasm_bindgen(method)]
    pub fn close(this: &VideoFrame);

    /// The canvas's 2D context, which web-sys lets draw no `VideoFrame`.
    pub type Canvas2d;

    #[wasm_bindgen(method, js_name = drawImage, catch)]
    pub fn draw(this: &Canvas2d, frame: &VideoFrame, x: f64, y: f64) -> Result<(), JsValue>;
}

/// Whether this page has a decoder. Browsers give one to secure pages only.
pub fn available() -> bool {
    js_sys::Reflect::has(&js_sys::global(), &"VideoDecoder".into()).unwrap_or(false)
}

/// A plain JS object.
pub fn object(fields: &[(&str, JsValue)]) -> JsValue {
    let object = js_sys::Object::new();
    for (name, value) in fields {
        // setting a field of a fresh object cannot fail
        let _ = js_sys::Reflect::set(&object, &(*name).into(), value);
    }
    object.into()
}
