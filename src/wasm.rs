//! Host buffers stay in JS unless pixel work or a JPEG trailer scan needs the full input.
use crate::{Error, Inspection, Metadata, PreparedImage, Request, View, codec};
use js_sys::Uint8Array;
use serde::Serialize;
use wasm_bindgen::prelude::*;

type JsResult<T> = Result<T, JsValue>;

impl From<Error> for JsValue {
    fn from(e: Error) -> Self {
        let error = js_sys::Error::new(&e.to_string());
        error.set_name(match e {
            Error::Unsupported => "Unsupported",
            Error::Corrupt => "Corrupt",
            Error::Resource(_) => "Resource",
            Error::InvalidRegion { .. } => "InvalidRegion",
            Error::Constraints(_) => "Constraints",
            Error::Io(_) => "Io",
        });
        error.into()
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
        Err(Error::Constraints("invalid limits or allowLossy flag").into())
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
    Ok(Header(crate::inspect(prefix, file_len)?))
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

    pub fn metadata(&self) -> JsResult<JsValue> {
        js(self.info()?)
    }

    pub fn validate(&self, value: JsValue) -> JsResult<()> {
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

    pub fn prepare(&self, bytes: Uint8Array, value: JsValue) -> JsResult<Prepared> {
        let (meta, copied) = self.check(&bytes)?;
        let request = request(value, meta)?;
        let len = copied.as_ref().map_or(meta.encoded_len, Vec::len);
        let plan = meta.plan(&request, Some(len))?;
        if plan.passthrough {
            return Ok(Prepared {
                view: meta.view(plan, meta.format, len, None),
                bytes: if len == meta.encoded_len {
                    bytes
                } else {
                    bytes.subarray(0, len as u32)
                },
            });
        }
        let input = copied.unwrap_or_else(|| copy_input(&bytes));
        Ok(codec::prepare(meta, &input, plan, &request)?.into())
    }

    pub fn decode(&self, bytes: Uint8Array) -> JsResult<Decoded> {
        let (meta, copied) = self.check(&bytes)?;
        meta.check_decode_budget(true)?;
        let input = copied.unwrap_or_else(|| copy_input(&bytes));
        Ok(Decoded(codec::decode(meta, &input)?))
    }
}

#[wasm_bindgen]
pub struct Decoded(crate::Decoded);

#[wasm_bindgen]
impl Decoded {
    pub fn prepare(&self, value: JsValue) -> JsResult<Prepared> {
        Ok(self.0.prepare(&request(value, self.0.metadata())?)?.into())
    }
}

#[wasm_bindgen]
pub struct Prepared {
    view: View,
    bytes: Uint8Array,
}

impl From<PreparedImage<'_>> for Prepared {
    fn from(p: PreparedImage) -> Self {
        #[cfg(feature = "metrics")]
        crate::metrics::copied(p.bytes.len());
        Prepared {
            bytes: Uint8Array::from(p.bytes.as_ref()),
            view: p.view,
        }
    }
}

#[wasm_bindgen]
impl Prepared {
    #[wasm_bindgen(getter)]
    pub fn bytes(&self) -> Uint8Array {
        self.bytes.clone()
    }

    pub fn info(&self) -> JsResult<JsValue> {
        js(&self.view)
    }

    #[wasm_bindgen(js_name = toOriginalRegion)]
    pub fn to_original_region(&self, rect: JsValue) -> JsResult<JsValue> {
        js(&self
            .view
            .to_original_region(serde_wasm_bindgen::from_value(rect)?)?)
    }

    pub fn compatible(&self, saved: &str, current: &str, value: JsValue) -> JsResult<bool> {
        Ok(self
            .view
            .compatible(saved, current, &serde_wasm_bindgen::from_value(value)?))
    }
}

#[cfg(feature = "metrics")]
#[wasm_bindgen]
pub fn counts() -> JsResult<JsValue> {
    js(&crate::metrics::counts())
}
