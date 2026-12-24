//! WebAssembly bindings: `render(html, options)` for Node.js and browsers.

use html_pdf::{Encryption, Font, Options};
use js_sys::{Array, ArrayBuffer, Function, Reflect, Uint8Array};
use wasm_bindgen::prelude::*;

#[wasm_bindgen(typescript_custom_section)]
const TYPES: &str = r#"
/** Font, image or stylesheet bytes: a Uint8Array (Node.js Buffer included) or an ArrayBuffer. */
export type Bytes = Uint8Array | ArrayBuffer;

export interface RenderOptions {
  /**
   * TrueType (.ttf) fonts. CSS font-family picks among them by family name,
   * weight and style; unknown families, generic ones included, use the first font.
   */
  fonts: Bytes[];
  /** Page width and height in points (1/72 in). Default A4. `@page { size }` in the document wins. */
  pageSize?: [number, number];
  /**
   * Margins in points: one number for all sides, or [top, right, bottom, left].
   * Default 1 cm. `@page { margin }` in the document wins.
   */
  margin?: number | [number, number, number, number];
  /**
   * Returns the bytes behind an <img src> that is not a data: URI or a
   * <link rel="stylesheet" href> (UTF-8 CSS), or undefined to skip it. Gets the
   * attribute value as written. Called synchronously: fetch resources beforehand.
   */
  resources?: (src: string) => Bytes | undefined | null;
  /**
   * Password protection with AES-128. `userPassword` opens the document (empty: no prompt);
   * `ownerPassword` lifts the restrictions. Printing, copying and changes are off unless allowed.
   */
  /** Writes PDF/A-2b (PDF/A-3b with attachments) for archiving. Not with `encryption`. */
  pdfa?: boolean;
  /**
   * Writes a tagged PDF (PDF/UA-1): headings, lists, tables, figures with their alt text and
   * links in a structure tree for screen readers. Backgrounds and page-margin boxes are artifacts.
   */
  tagged?: boolean;
  encryption?: {
    userPassword?: string;
    ownerPassword?: string;
    allowPrint?: boolean;
    allowCopy?: boolean;
    allowModify?: boolean;
  };
}

/** Renders HTML to PDF bytes. Throws if a font cannot be used. */
export function render(html: string, options: RenderOptions): Uint8Array;
"#;

fn bytes(v: JsValue) -> Option<Vec<u8>> {
    if let Some(a) = v.dyn_ref::<Uint8Array>() {
        Some(a.to_vec())
    } else {
        v.dyn_ref::<ArrayBuffer>()
            .map(|b| Uint8Array::new(b).to_vec())
    }
}

/// Numbers from a number or an array of numbers; `None` for anything else.
fn numbers(v: &JsValue) -> Option<Vec<f32>> {
    if Array::is_array(v) {
        Array::from(v)
            .iter()
            .map(|x| x.as_f64().map(|n| n as f32))
            .collect()
    } else {
        v.as_f64().map(|n| vec![n as f32])
    }
}

#[wasm_bindgen(skip_typescript)]
pub fn render(html: &str, options: &JsValue) -> Result<Vec<u8>, JsError> {
    let get =
        |key: &str| Reflect::get(options, &JsValue::from_str(key)).unwrap_or(JsValue::UNDEFINED);

    let fonts = get("fonts");
    if !Array::is_array(&fonts) {
        return Err(JsError::new(
            "options.fonts must be an array of Uint8Array or ArrayBuffer",
        ));
    }
    let data: Vec<Vec<u8>> = Array::from(&fonts)
        .iter()
        .map(|f| {
            bytes(f).ok_or_else(|| {
                JsError::new("options.fonts must hold Uint8Array or ArrayBuffer values")
            })
        })
        .collect::<Result<_, _>>()?;
    let fonts = data
        .iter()
        .map(|d| Font::new(d))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| JsError::new(&e.to_string()))?;
    let mut opts = Options::new(fonts);

    let page_size = get("pageSize");
    if !page_size.is_undefined() {
        match numbers(&page_size).as_deref() {
            Some(&[w, h]) => opts.page_size = (w, h),
            _ => {
                return Err(JsError::new(
                    "options.pageSize must be [width, height] in points",
                ));
            }
        }
    }
    let margin = get("margin");
    if !margin.is_undefined() {
        opts.margin = match numbers(&margin).as_deref() {
            Some(&[m]) => [m; 4],
            Some(&[t, r, b, l]) => [t, r, b, l],
            _ => {
                return Err(JsError::new(
                    "options.margin must be a number or [top, right, bottom, left]",
                ));
            }
        };
    }
    if let Ok(f) = get("resources").dyn_into::<Function>() {
        opts.resources = Some(Box::new(move |src: &str| {
            bytes(f.call1(&JsValue::NULL, &JsValue::from_str(src)).ok()?)
        }));
    }

    opts.pdfa = get("pdfa").as_bool().unwrap_or(false);
    opts.tagged = get("tagged").as_bool().unwrap_or(false);
    let enc = get("encryption");
    if enc.is_object() {
        let field =
            |key: &str| Reflect::get(&enc, &JsValue::from_str(key)).unwrap_or(JsValue::UNDEFINED);
        let text = |key: &str| field(key).as_string().unwrap_or_default();
        let flag = |key: &str| field(key).as_bool().unwrap_or(false);
        opts.encryption = Some(Encryption {
            user_password: text("userPassword"),
            owner_password: text("ownerPassword"),
            allow_print: flag("allowPrint"),
            allow_copy: flag("allowCopy"),
            allow_modify: flag("allowModify"),
        });
    }

    html_pdf::render(html, &opts).map_err(|e| JsError::new(&e.to_string()))
}
