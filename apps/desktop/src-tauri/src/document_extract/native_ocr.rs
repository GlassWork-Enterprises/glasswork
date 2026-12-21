use std::path::Path;

pub(crate) struct NativeOcrResult {
    pub(crate) text: String,
    pub(crate) confidence: Option<f32>,
}

#[cfg(target_os = "macos")]
pub(crate) const BACKEND: &str = "macos_vision";

#[cfg(not(target_os = "macos"))]
pub(crate) const BACKEND: &str = "native_ocr";

#[cfg(target_os = "macos")]
pub(crate) fn extract_image_text(path: &Path) -> Result<NativeOcrResult, String> {
    use objc2::rc::autoreleasepool;
    use objc2::runtime::AnyObject;
    use objc2::AnyThread;
    use objc2_foundation::{NSArray, NSDictionary, NSString, NSURL};
    use objc2_vision::{
        VNImageOption, VNImageRequestHandler, VNRecognizeTextRequest, VNRequest,
        VNRequestTextRecognitionLevel,
    };

    autoreleasepool(|_| {
        let request = unsafe { VNRecognizeTextRequest::init(VNRecognizeTextRequest::alloc()) };
        request.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
        request.setUsesLanguageCorrection(true);

        let request_for_handler: objc2::rc::Retained<VNRequest> =
            request.clone().into_super().into_super();
        let requests = NSArray::from_retained_slice(&[request_for_handler]);
        let path = NSString::from_str(&path.to_string_lossy());
        let url = NSURL::fileURLWithPath(&path);
        let options = NSDictionary::<VNImageOption, AnyObject>::new();
        let handler = unsafe {
            VNImageRequestHandler::initWithURL_options(
                VNImageRequestHandler::alloc(),
                &url,
                &options,
            )
        };
        handler.performRequests_error(&requests).map_err(|error| {
            format!("macOS Vision OCR failed: {}", error.localizedDescription())
        })?;

        let results = request
            .results()
            .ok_or_else(|| "macOS Vision OCR returned no result set.".to_string())?;
        let mut lines = Vec::new();
        let mut confidences = Vec::new();
        for observation in results.iter() {
            let candidates = observation.topCandidates(1);
            let Some(candidate) = candidates.firstObject() else {
                continue;
            };
            let text = candidate.string().to_string();
            if !text.trim().is_empty() {
                lines.push(text);
                confidences.push(candidate.confidence());
            }
        }
        let confidence = (!confidences.is_empty())
            .then(|| confidences.iter().sum::<f32>() / confidences.len() as f32);
        Ok(NativeOcrResult {
            text: lines.join("\n").trim().to_string(),
            confidence,
        })
    })
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn extract_image_text(_path: &Path) -> Result<NativeOcrResult, String> {
    Err("No packaged native OCR backend is available on this platform.".to_string())
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn recognizes_text_without_external_ocr_tools() {
        let directory = tempfile::tempdir().expect("temp directory");
        let image_path = directory.path().join("agreement.png");
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="1200" height="300" viewBox="0 0 1200 300">
          <rect width="1200" height="300" fill="#ffffff"/>
          <text x="60" y="130" font-family="JetBrains Mono" font-size="64" fill="#000000">SPORTS CLUBS AGREEMENT</text>
          <text x="60" y="220" font-family="JetBrains Mono" font-size="52" fill="#000000">Racquet Brands LLC</text>
        </svg>"##;
        let raster =
            crate::spreadsheet::render::raster::rasterize(svg, 1.0).expect("rasterize OCR fixture");
        std::fs::write(&image_path, raster.png).expect("write OCR fixture");

        let result = extract_image_text(&image_path).expect("native OCR");

        assert!(result.text.contains("SPORTS CLUBS AGREEMENT"));
        assert!(result.text.contains("Racquet Brands"));
        assert!(result.confidence.is_some());
    }
}
