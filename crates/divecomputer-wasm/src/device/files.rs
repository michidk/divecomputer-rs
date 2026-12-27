//! Mounted-device directory selections using the same pure parsers and backup format.
use super::{DownloadedIdentity, ParserContext, RawMetadata, emit, metadata::files::black_record};
use core::ops::ControlFlow;
use divecomputer::protocol::{divesoft_freedom, garmin_descent, xdeep_black};
use divecomputer::transport::web::WebFileStore;
use divecomputer::{Error, Result, dive::RawDive, transport::storage::FileStore};
use js_sys::{Array, Function};
use wasm_bindgen::prelude::*;

const MAX_FILE_BYTES: usize = 16 * 1024 * 1024;
const MAX_TOTAL_BYTES: usize = 64 * 1024 * 1024;
const MAX_ENTRIES: usize = 4096;

/// Imports dives from Files selected with a directory-upload input.
/// The selected folder must contain Garmin/Activity, DIVELOG or LBDATA.
/// Metadata selects the family and any explicit disputed-field interpretation.
/// Black records use a lossless envelope: u32le summary length, summary, profile.
/// Each file is bounded to 16 MiB and emitted records together to 64 MiB.
///
/// # Errors
/// Invalid paths, unsupported context, malformed files, limits or callback errors.
#[wasm_bindgen(js_name = downloadFileDevice)]
pub async fn download_file_device(
    files: Array,
    metadata: JsValue,
    fingerprint: Option<Vec<u8>>,
    on_dive: Option<Function>,
) -> std::result::Result<JsValue, JsError> {
    let metadata: RawMetadata = serde_wasm_bindgen::from_value(metadata)?;
    super::check_fingerprint(
        fingerprint.as_deref(),
        4,
        "file fingerprint must contain four bytes",
    )?;
    let mut store = WebFileStore::new(&files, MAX_ENTRIES)?;
    let dives = Array::new();
    let mut callback_error = None;
    let mut download = Download {
        metadata: &metadata,
        dives: &dives,
        callback: on_dive.as_ref(),
        callback_error: &mut callback_error,
        total: 0,
        error: None,
    };
    download.run(&mut store, fingerprint.as_deref()).await?;
    if let Some(error) = download.error {
        return Err(error.into());
    }
    if let Some(error) = callback_error {
        return Err(JsError::new(&format!("onDive threw: {error:?}")));
    }
    DownloadedIdentity {
        model: metadata.family.clone(),
        code: metadata.model_code,
        serial: metadata.serial,
        firmware: String::new(),
        cleanup_warning: None,
        parser_context: metadata.parser_context,
    }
    .result(
        &metadata.family,
        metadata.reference_year.map_or_else(
            || {
                i16::try_from(js_sys::Date::new_0().get_utc_full_year())
                    .map_err(|_| JsError::new("browser reference year"))
            },
            Ok,
        )?,
        dives,
    )
}
struct Download<'a> {
    metadata: &'a RawMetadata,
    dives: &'a Array,
    callback: Option<&'a Function>,
    callback_error: &'a mut Option<JsValue>,
    total: usize,
    error: Option<Error>,
}
impl Download<'_> {
    fn emit(&mut self, raw: &RawDive) -> ControlFlow<()> {
        let Some(total) = self
            .total
            .checked_add(raw.data().len())
            .filter(|total| *total <= MAX_TOTAL_BYTES)
        else {
            self.error = Some(Error::Unsupported("imported dive data exceeds 64 MiB"));
            return ControlFlow::Break(());
        };
        self.total = total;
        emit(
            raw,
            self.metadata,
            self.dives,
            self.callback,
            self.callback_error,
        )
    }
    async fn run(&mut self, store: &mut impl FileStore, fingerprint: Option<&[u8]>) -> Result<()> {
        let outcome = match (self.metadata.family.as_str(), self.metadata.parser_context) {
            ("garmin-descent", None) => {
                garmin_descent::download_files(
                    store,
                    MAX_FILE_BYTES,
                    MAX_ENTRIES,
                    fingerprint,
                    || false,
                    |raw| self.emit(&raw),
                )
                .await
            }
            (
                "divesoft-freedom",
                Some(ParserContext::Divesoft {
                    tail,
                    route: super::metadata::files::DivesoftRoute::Files,
                }),
            ) => {
                divesoft_freedom::download_files(
                    store,
                    MAX_FILE_BYTES,
                    MAX_ENTRIES,
                    tail.protocol(),
                    fingerprint,
                    || false,
                    |raw| self.emit(&raw),
                )
                .await
            }
            ("xdeep-black", Some(ParserContext::Black { .. })) => {
                xdeep_black::download(
                    store,
                    MAX_FILE_BYTES,
                    MAX_ENTRIES,
                    fingerprint,
                    || false,
                    |record| match black_record(&record) {
                        Ok(raw) => self.emit(&raw),
                        Err(error) => {
                            self.error = Some(error);
                            ControlFlow::Break(())
                        }
                    },
                )
                .await
            }
            _ => Err(Error::Unsupported(
                "mounted-file family requires its explicit parser context",
            )),
        };
        outcome.map(|_| ())
    }
}
