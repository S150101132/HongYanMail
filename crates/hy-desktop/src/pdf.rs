//! PDF 附件逐页预览：Windows 自带的 Windows.Data.Pdf 渲染成 PNG（原系统用 QtPdf）。
//! 只留最近打开的一份，关预览或换附件时放掉。

use hy_core::error::{AppError, AppResult, ErrorCode};
use std::sync::Mutex;
use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
use windows::Storage::Streams::{DataReader, DataWriter, InMemoryRandomAccessStream};

static OPEN: Mutex<Option<(String, String, PdfDocument)>> = Mutex::new(None);

/// 一页的 PNG 和尺寸：页号、总页数、宽、高、高宽比。
pub struct Page {
    pub page: u32,
    pub pages: u32,
    pub width: u32,
    pub height: u32,
    pub ratio: f64,
    pub png: Vec<u8>,
}

fn unavailable<E>(_: E) -> AppError {
    AppError::new(ErrorCode::PreviewUnavailable)
}

/// 这份附件（data 只在第一次打开时用）第 page 页，宽 width 像素（200–3000，高不超过 6000）。
pub fn page(
    mid: &str,
    part: &str,
    data: impl FnOnce() -> AppResult<Vec<u8>>,
    page: i64,
    width: i64,
) -> AppResult<Page> {
    crate::com::mta();
    let mut open = OPEN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if !open.as_ref().is_some_and(|(m, p, _)| m == mid && p == part) {
        *open = None;
        let document = load(&data()?).map_err(unavailable)?;
        if document.PageCount().map_err(unavailable)? < 1 {
            return Err(AppError::new(ErrorCode::PreviewUnavailable));
        }
        *open = Some((mid.to_owned(), part.to_owned(), document));
    }
    let Some((_, _, document)) = open.as_ref() else { return Err(AppError::new(ErrorCode::PreviewUnavailable)) };
    render(document, page, width).map_err(unavailable)?.ok_or_else(|| AppError::new(ErrorCode::PreviewUnavailable))
}

pub fn close() {
    *OPEN.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
}

/// 损坏或带密码的 PDF 在这里失败。
fn load(data: &[u8]) -> windows::core::Result<PdfDocument> {
    let stream = InMemoryRandomAccessStream::new()?;
    let writer = DataWriter::CreateDataWriter(&stream)?;
    writer.WriteBytes(data)?;
    writer.StoreAsync()?.join()?;
    writer.DetachStream()?;
    stream.Seek(0)?;
    PdfDocument::LoadFromStreamAsync(&stream)?.join()
}

fn render(document: &PdfDocument, page: i64, width: i64) -> windows::core::Result<Option<Page>> {
    let pages = document.PageCount()?;
    let index = page.clamp(0, i64::from(pages) - 1) as u32;
    let one = document.GetPage(index)?;
    let size = one.Size()?;
    if size.Width <= 0.0 || size.Height <= 0.0 {
        return Ok(None);
    }
    let ratio = f64::from(size.Height) / f64::from(size.Width);
    let width = width.clamp(200, 3000) as u32;
    let height = (f64::from(width) * ratio).clamp(1.0, 6000.0) as u32;
    let options = PdfPageRenderOptions::new()?;
    options.SetDestinationWidth(width)?;
    options.SetDestinationHeight(height)?;
    // 没有背景的页画在白纸上（和原系统相同）。
    options.SetBackgroundColor(windows::UI::Color { A: 255, R: 255, G: 255, B: 255 })?;
    let out = InMemoryRandomAccessStream::new()?;
    one.RenderWithOptionsToStreamAsync(&out, &options)?.join()?;
    let n = out.Size()? as u32;
    let reader = DataReader::CreateDataReader(&out.GetInputStreamAt(0)?)?;
    reader.LoadAsync(n)?.join()?;
    let mut png = vec![0; n as usize];
    reader.ReadBytes(&mut png)?;
    Ok(Some(Page { page: index, pages, width, height, ratio, png }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一页 A4（595×842 点）、画一个黑框的最小 PDF，xref 偏移现算。
    fn tiny_pdf() -> Vec<u8> {
        let content = "0 0 0 RG 50 50 495 742 re S";
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Contents 4 0 R >>".to_owned(),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        ];
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (i, body) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend(format!("{} 0 obj\n{body}\nendobj\n", i + 1).bytes());
        }
        let xref = out.len();
        out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
        for o in offsets {
            out.extend(format!("{o:010} 00000 n \n").bytes());
        }
        out.extend(
            format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).bytes(),
        );
        out
    }

    #[test]
    fn renders_a_page_as_png_and_refuses_junk() {
        let p = page("m1", "2", || Ok(tiny_pdf()), 5, 400).expect("render");
        assert_eq!((p.page, p.pages, p.width), (0, 1, 400));
        assert!((p.ratio - 842.0 / 595.0).abs() < 0.01 && p.height == (400.0 * p.ratio) as u32);
        assert!(p.png.starts_with(b"\x89PNG"));
        // 同一份附件不再取数据。
        assert!(page("m1", "2", || panic!("cached"), 0, 100).is_ok_and(|p| p.width == 200));
        close();
        let junk = page("m1", "3", || Ok(b"%PDF-1.4 not really".to_vec()), 0, 400);
        assert_eq!(junk.err().map(|e| e.code), Some(ErrorCode::PreviewUnavailable));
    }
}
