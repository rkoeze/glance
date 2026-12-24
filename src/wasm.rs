//! Host buffers stay in JS. Only headers and inputs requiring pixel work cross into Wasm.
use crate::{Error, Inspection, Metadata, Operation, PreparedImage, Request, View, codec, inspect};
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
        Err(Error::Constraints("invalid limits, output formats or JPEG quality").into())
    }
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

    pub fn plan(&self, value: JsValue) -> JsResult<JsValue> {
        let meta = self.info()?;
        js(&meta.plan(&request(value, meta)?)?)
    }

    fn check(&self, bytes: &Uint8Array) -> JsResult<&Metadata> {
        let meta = self.info()?;
        let len = bytes.length();
        if len as usize != meta.encoded_len {
            return Err(Error::Corrupt.into());
        }
        let tail = match meta.format {
            crate::Format::Png => 12,
            crate::Format::Jpeg => 4097,
            crate::Format::Webp => 0,
        };
        let end = bytes.subarray(len.saturating_sub(tail), len).to_vec();
        #[cfg(feature = "metrics")]
        crate::metrics::copied(end.len());
        inspect::check_end(meta.format, &end)?;
        Ok(meta)
    }

    pub fn prepare(&self, bytes: Uint8Array, value: JsValue) -> JsResult<Prepared> {
        let meta = self.check(&bytes)?;
        let request = request(value, meta)?;
        let plan = meta.plan(&request)?;
        if plan.operation == Operation::Passthrough {
            return Ok(Prepared {
                view: meta.view(plan, meta.format, meta.encoded_len, None),
                bytes,
            });
        }
        #[cfg(feature = "metrics")]
        crate::metrics::copied(meta.encoded_len);
        Ok(codec::prepare(meta, &bytes.to_vec(), plan, &request)?.into())
    }

    pub fn decode(&self, bytes: Uint8Array) -> JsResult<Decoded> {
        let meta = self.check(&bytes)?;
        meta.check_decode_budget(true)?;
        #[cfg(feature = "metrics")]
        crate::metrics::copied(meta.encoded_len);
        Ok(Decoded(codec::decode(meta, &bytes.to_vec())?))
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
