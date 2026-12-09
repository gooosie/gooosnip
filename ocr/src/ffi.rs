//! Hand-written bindings to the C ABI from RapidOCRLite v5.0.0a17 (fc117336).
//! No C++ STL type or exception crosses this boundary. setup/test scripts check
//! these layouts against the header extracted from the checksum-pinned SDK.
use std::{
    ffi::{c_char, c_int, c_void},
    mem::{offset_of, size_of},
};

#[repr(C)]
pub struct Options {
    pub struct_size: c_int,
    pub backend: c_int,
    pub det_threshold: f32,
    pub det_box_threshold: f32,
    pub det_unclip_ratio: f32,
    pub det_limit_side_len: c_int,
    pub rec_height: c_int,
    pub rec_max_width: c_int,
    pub rec_batch_size: c_int,
    pub rec_batch_width_bucket: c_int,
    pub rec_parallelism: c_int,
    pub hybrid_graph_parallelism: c_int,
    pub det_batch_size: c_int,
    pub batch_preprocess_parallelism: c_int,
    pub image_batch_parallelism: c_int,
    pub det_limit_type: c_int,
    pub det_mean: [f32; 3],
    pub det_std: [f32; 3],
    pub rec_mean: [f32; 3],
    pub rec_std: [f32; 3],
    pub det_use_dilation: c_int,
    pub det_max_candidates: c_int,
    pub vulkan_device_index: c_int,
    pub rec_fast_mode: c_int,
    pub model_type: c_int,
    pub use_cls: c_int,
    pub cls_thresh: f32,
    pub cls_batch_size: c_int,
    pub cls_height: c_int,
    pub cls_width: c_int,
    pub cls_crop_long_lines: c_int,
    pub cls_model: *const c_char,
}
#[repr(C)]
pub struct Image {
    pub width: c_int,
    pub height: c_int,
    pub rgb: *const u8,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}
#[repr(C)]
pub struct TextBox {
    pub text: *const c_char,
    pub confidence: f32,
    pub bbox_x: c_int,
    pub bbox_y: c_int,
    pub bbox_w: c_int,
    pub bbox_h: c_int,
    pub corners: [Point; 4],
}
#[repr(C)]
#[derive(Default)]
pub struct Output {
    pub items: *mut TextBox,
    pub count: usize,
}
#[repr(C)]
pub struct Word {
    pub text: *const c_char,
    pub confidence: f64,
    pub corners: [Point; 4],
}
#[repr(C)]
#[derive(Default)]
pub struct Words {
    pub items: *mut Word,
    pub count: usize,
}
#[repr(C)]
#[derive(Default)]
pub struct CpuInfo {
    pub avx2_compiled: c_int,
    pub avx512_compiled: c_int,
    pub neon_compiled: c_int,
    pub avx2: c_int,
    pub avx512: c_int,
    pub neon: c_int,
    pub threads: c_int,
    pub active_isa: [c_char; 16],
}
pub type Init = unsafe extern "C" fn(*mut Options, usize);
pub type Create = unsafe extern "C" fn(
    *const c_char,
    *const c_char,
    *const c_char,
    *const Options,
) -> *mut c_void;
pub type Destroy = unsafe extern "C" fn(*mut c_void);
pub type Recognize = unsafe extern "C" fn(*mut c_void, *const Image, *mut Output) -> c_int;
pub type Free = unsafe extern "C" fn(*mut Output);
pub type LastError = unsafe extern "C" fn() -> *const c_char;
pub type QueryCpu = unsafe extern "C" fn(*mut CpuInfo);
pub type ActiveBackend = unsafe extern "C" fn(*const c_void) -> c_int;
pub type ResultWords = unsafe extern "C" fn(*const Output, usize, c_int, *mut Words) -> c_int;
pub type WordsFree = unsafe extern "C" fn(*mut Words);

pub fn abi_layout() -> String {
    format!("options.size={}\noptions.det_mean={}\noptions.rec_fast_mode={}\noptions.model_type={}\noptions.use_cls={}\noptions.cls_model={}\nimage.size={}\nimage.rgb={}\ntext.size={}\ntext.box={}\nresult.size={}\nresult.count={}\ncpu.size={}\ncpu.active_isa={}\nword.size={}\nword.box={}\nwords.size={}\n",
        size_of::<Options>(), offset_of!(Options,det_mean),offset_of!(Options,rec_fast_mode),
        offset_of!(Options,model_type),offset_of!(Options,use_cls),offset_of!(Options,cls_model),
        size_of::<Image>(),offset_of!(Image,rgb),size_of::<TextBox>(),offset_of!(TextBox,corners),
        size_of::<Output>(),offset_of!(Output,count),size_of::<CpuInfo>(),offset_of!(CpuInfo,active_isa),
        size_of::<Word>(),offset_of!(Word,corners),size_of::<Words>())
}
