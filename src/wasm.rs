//! Host buffers stay in JS unless pixel work or a JPEG trailer scan needs the full input.
use crate::{
    Error, Metadata, PreparedImage, Request, View, codec,
    inspect::{self, Inspection},
};
use js_sys::Uint8Array;
use serde::Serialize;
use wasm_bindgen::prelude::*;

type JsResult<T> = Result<T, JsValue>;

#[wasm_bindgen(typescript_custom_section)]
const TYPES: &str = include_str!("../extensions/pi-glance/types.d.ts");

fn js_error(error: &Error, message: &str) -> JsValue {
    let js = js_sys::Error::new(message);
    js.set_name(match error {
        Error::Unsupported => "Unsupported",
        Error::Corrupt => "Corrupt",
        Error::Resource(_) => "Resource",
        Error::InvalidRegion { .. } => "InvalidRegion",
        Error::Constraints(_) => "Constraints",
        Error::Io(_) => "Io",
    });
    js.into()
}

impl From<Error> for JsValue {
    fn from(e: Error) -> Self {
        js_error(&e, &e.to_string())
    }
}

fn js<T: Serialize>(v: &T) -> JsResult<JsValue> {
    Ok(v.serialize(&serde_wasm_bindgen::Serializer::json_compatible())?)
}

fn request(value: JsValue, meta: &Metadata) -> JsResult<Request> {
    if let Ok(request) = serde_wasm_bindgen::from_value(value.clone()) {
        return Ok(request);
    }
    let region = js_sys::Reflect::get(&value, &"region".into())?;
    if serde_wasm_bindgen::from_value::<Option<crate::Rect>>(region).is_err() {
        Err(Error::InvalidRegion {
            width: meta.width,
            height: meta.height,
        }
        .into())
    } else {
        Err(Error::Constraints("invalid limits").into())
    }
}

fn copy_input(bytes: &Uint8Array) -> Vec<u8> {
    #[cfg(feature = "metrics")]
    crate::metrics::copied(bytes.length() as usize);
    bytes.to_vec()
}

#[wasm_bindgen]
pub struct Header(Inspection);

#[wasm_bindgen(js_name = inspect)]
pub fn inspect_header(prefix: &[u8], file_len: usize) -> JsResult<Header> {
    #[cfg(feature = "metrics")]
    crate::metrics::copied(prefix.len());
    Ok(Header(inspect::inspect(prefix, file_len)?))
}

#[wasm_bindgen]
impl Header {
    fn info(&self) -> JsResult<&Metadata> {
        match &self.0 {
            Inspection::Ready(m) => Ok(m),
            Inspection::NeedMore(_) => Err(Error::Corrupt.into()),
        }
    }

    #[wasm_bindgen(getter)]
    pub fn needed(&self) -> usize {
        match self.0 {
            Inspection::NeedMore(n) => n,
            Inspection::Ready(_) => 0,
        }
    }

    #[cfg(feature = "benchmarks")]
    pub fn metadata(&self) -> JsResult<JsValue> {
        js(self.info()?)
    }

    pub fn validate(
        &self,
        #[wasm_bindgen(unchecked_param_type = "Request")] value: JsValue,
    ) -> JsResult<()> {
        let meta = self.info()?;
        // A JPEG trailer may put the file over budget even when the image
        // fits. Use a lower bound until prepare can check the complete input.
        let min_len = meta
            .jpeg_scan_start
            .map_or(meta.encoded_len, |start| start + 2);
        meta.plan(&request(value, meta)?, Some(min_len))?;
        Ok(())
    }

    // Reuse any bytes copied for a JPEG scan if we also need to decode.
    fn check(&self, bytes: &Uint8Array) -> JsResult<(&Metadata, Option<Vec<u8>>)> {
        let meta = self.info()?;
        let len = bytes.length();
        if len as usize != meta.encoded_len {
            return Err(Error::Corrupt.into());
        }
        let tail = match meta.format {
            crate::Format::Png => 12,
            crate::Format::Jpeg => 2,
            crate::Format::Webp => 0,
        };
        let end = copy_input(&bytes.subarray(len.saturating_sub(tail), len));
        let mut copied = None;
        let image_len = meta.image_len(&end, || copied.insert(copy_input(bytes)))?;
        if let Some(input) = &mut copied {
            input.truncate(image_len);
        }
        Ok((meta, copied))
    }

    #[wasm_bindgen(unchecked_return_type = "PreparedImage")]
    pub fn prepare(
        &self,
        bytes: Uint8Array,
        #[wasm_bindgen(unchecked_param_type = "Request")] value: JsValue,
    ) -> JsResult<JsValue> {
        let (meta, copied) = self.check(&bytes)?;
        let request = request(value, meta)?;
        let len = copied.as_ref().map_or(meta.encoded_len, Vec::len);
        let plan = meta.plan(&request, Some(len))?;
        if plan.passthrough {
            return js(&JsImage {
                view: meta.view(plan, meta.format),
                bytes: if len == meta.encoded_len {
                    bytes
                } else {
                    bytes.subarray(0, len as u32)
                },
            });
        }
        let input = copied.unwrap_or_else(|| copy_input(&bytes));
        rendered(meta, codec::prepare(meta, &input, plan))
    }

    #[cfg(feature = "benchmarks")]
    pub fn decode(&self, bytes: Uint8Array) -> JsResult<Decoded> {
        let (meta, copied) = self.check(&bytes)?;
        meta.check_decode_budget(true)?;
        let input = copied.unwrap_or_else(|| copy_input(&bytes));
        Ok(Decoded(crate::benchmark::decode_bytes(meta, &input)?))
    }
}

#[cfg(feature = "benchmarks")]
#[wasm_bindgen]
pub struct Decoded(crate::benchmark::Decoded);

#[cfg(feature = "benchmarks")]
#[wasm_bindgen]
impl Decoded {
    #[wasm_bindgen(unchecked_return_type = "PreparedImage")]
    pub fn prepare(
        &self,
        #[wasm_bindgen(unchecked_param_type = "Request")] value: JsValue,
    ) -> JsResult<JsValue> {
        let meta = self.0.metadata();
        rendered(meta, self.0.prepare(&request(value, meta)?))
    }
}

// Serialize the envelope and view, but pass through the JS array by identity.
#[derive(Serialize)]
struct JsImage {
    #[serde(with = "serde_wasm_bindgen::preserve")]
    bytes: Uint8Array,
    view: View,
}

fn rendered(meta: &Metadata, result: crate::Result<PreparedImage>) -> JsResult<JsValue> {
    // Only suggest a smaller region after an encoding attempt, not during validation.
    let image = result.map_err(|e| match e {
        Error::Constraints(_) => {
            let message = format!(
                "Original {} × {}. {e}. Try a smaller region.",
                meta.width, meta.height
            );
            js_error(&e, &message)
        }
        _ => e.into(),
    })?;
    #[cfg(feature = "metrics")]
    crate::metrics::copied(image.bytes.len());
    js(&JsImage {
        bytes: Uint8Array::from(image.bytes.as_slice()),
        view: image.view,
    })
}

#[cfg(feature = "benchmarks")]
#[wasm_bindgen(js_name = toOriginalRegion)]
pub fn to_original_region(view: JsValue, rect: JsValue) -> JsResult<JsValue> {
    js(&crate::benchmark::to_original_region(
        &serde_wasm_bindgen::from_value(view)?,
        serde_wasm_bindgen::from_value(rect)?,
    )?)
}

#[cfg(feature = "benchmarks")]
#[wasm_bindgen]
pub fn compatible(
    view: JsValue,
    byte_len: usize,
    saved: &str,
    current: &str,
    value: JsValue,
) -> JsResult<bool> {
    Ok(crate::benchmark::compatible(
        &serde_wasm_bindgen::from_value(view)?,
        byte_len,
        saved,
        current,
        &serde_wasm_bindgen::from_value(value)?,
    ))
}

#[cfg(feature = "metrics")]
#[wasm_bindgen]
pub fn counts() -> JsResult<JsValue> {
    js(&crate::metrics::counts())
}
