//! Detection: feed the non-authoritative raw names to `chardetng`, then
//! validate the guess with `encoding_rs` before mapping it to a Windows
//! code page.

use crate::code_page::code_page_for_encoding;
use crate::{ChoiceTarget, Detection, NameCatalog};

/// Cap on the byte stream handed to the detector.
const SAMPLE_LIMIT: usize = 256 * 1024;
/// Too little non-ASCII text makes every statistical guess unreliable.
const MIN_NON_ASCII: usize = 8;

pub(crate) fn detect(catalog: &NameCatalog) -> Option<Detection> {
    let mut sample = Vec::new();
    let mut non_ascii = 0usize;

    for name in &catalog.names {
        if name.authoritative {
            continue;
        }
        let basename = name
            .bytes
            .rsplit(|byte| *byte == b'/' || *byte == b'\\')
            .next()
            .unwrap_or(&name.bytes);
        if basename.is_empty() || basename.iter().all(|byte| byte.is_ascii()) {
            continue;
        }
        non_ascii += basename.iter().filter(|byte| !byte.is_ascii()).count();
        if sample.len() + basename.len() + 1 > SAMPLE_LIMIT {
            break;
        }
        sample.extend_from_slice(basename);
        sample.push(b'\n');
    }

    if sample.is_empty() || non_ascii < MIN_NON_ASCII {
        return None;
    }

    let mut detector = chardetng::EncodingDetector::new();
    if !detector.feed(&sample, true) {
        return None;
    }
    let (encoding, mut confident) = detector.guess_assess(None, true);

    // A guess that cannot decode the very bytes it was derived from is not
    // worth surfacing as confident.
    let (_, had_errors) = encoding.decode_without_bom_handling(&sample);
    if had_errors {
        confident = false;
    }

    let code_page = code_page_for_encoding(encoding)?;
    Some(Detection {
        target: ChoiceTarget::CodePage(code_page),
        confident,
    })
}
