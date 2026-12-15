//! 附件预览：Office Open XML（.xlsx / .docx / .pptx）转安全 HTML，以及 SVG 清洗。
//!
//! 移植自原系统 `coremail_desktop/mime/office.py`。只读字节，不联网、不落盘、不执行宏、
//! 忽略外部关系并限制所有解压与输出大小；输出的 HTML 对全部文档文本做了转义，
//! 上层仍会经由正文清洗器并在无脚本沙箱框内展示。

pub mod docx;
pub mod package;
pub mod pptx;
pub mod svg;
pub mod xlsx;

pub use docx::docx_html;
pub use package::{
    CidImages, MAX_HTML_CHARS, MAX_IMAGE_BYTES, MAX_PART_BYTES, MAX_PARTS, MAX_TOTAL_BYTES, OfficeError, Package,
    RenderedDocument,
};
pub use pptx::pptx_html;
pub use svg::sanitize_svg;
pub use xlsx::{SHEET_CELLS, SHEET_COLS, SHEET_ROWS, Sheet, xlsx_sheets};
