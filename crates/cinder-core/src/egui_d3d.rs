//! Draws egui's output with Direct3D 11, on Cinder's own device.
//!
//! Used for Cinder's pages inside Discord's settings: they are rendered on
//! Cinder's thread into a composition swap chain ([`SwapTarget`]) that
//! Discord's DirectComposition tree shows (see `overlay` and `page_view`).
//! Nothing here touches Discord's device.
//!
//! The shaders are compiled at start with `D3DCompile` (`d3dcompiler_47.dll`,
//! part of Windows). Colours stay in gamma space, as egui produces them
//! (premultiplied sRGB), and are blended there: the same as egui's other
//! renderers on a non-sRGB target.

use crate::com::{check, method, out, proc_address, query, Com, Obj};
use eframe::egui::{self, epaint, ClippedPrimitive, TextureId, TexturesDelta};
use std::collections::HashMap;
use std::ffi::c_void;
use windows_sys::core::{GUID, HRESULT};
use windows_sys::Win32::Foundation::RECT;

// ID3D11Device
const DEV_CREATE_BUFFER: usize = 3;
const DEV_CREATE_TEXTURE2D: usize = 5;
const DEV_CREATE_SRV: usize = 7;
const DEV_CREATE_RTV: usize = 9;
const DEV_CREATE_INPUT_LAYOUT: usize = 11;
const DEV_CREATE_VERTEX_SHADER: usize = 12;
const DEV_CREATE_PIXEL_SHADER: usize = 15;
const DEV_CREATE_BLEND_STATE: usize = 20;
const DEV_CREATE_RASTERIZER_STATE: usize = 22;
const DEV_CREATE_SAMPLER_STATE: usize = 23;
// ID3D11DeviceContext
const CTX_VS_SET_CONSTANT_BUFFERS: usize = 7;
const CTX_PS_SET_SHADER_RESOURCES: usize = 8;
const CTX_PS_SET_SHADER: usize = 9;
const CTX_PS_SET_SAMPLERS: usize = 10;
const CTX_VS_SET_SHADER: usize = 11;
const CTX_DRAW_INDEXED: usize = 12;
const CTX_MAP: usize = 14;
const CTX_UNMAP: usize = 15;
const CTX_IA_SET_INPUT_LAYOUT: usize = 17;
const CTX_IA_SET_VERTEX_BUFFERS: usize = 18;
const CTX_IA_SET_INDEX_BUFFER: usize = 19;
const CTX_IA_SET_PRIMITIVE_TOPOLOGY: usize = 24;
const CTX_OM_SET_RENDER_TARGETS: usize = 33;
const CTX_OM_SET_BLEND_STATE: usize = 35;
const CTX_RS_SET_STATE: usize = 43;
const CTX_RS_SET_VIEWPORTS: usize = 44;
const CTX_RS_SET_SCISSOR_RECTS: usize = 45;
const CTX_UPDATE_SUBRESOURCE: usize = 48;
const CTX_CLEAR_RTV: usize = 50;
// ID3DBlob
const BLOB_POINTER: usize = 3;
const BLOB_SIZE: usize = 4;
// IDXGIDevice / IDXGIObject / IDXGIFactory2 / IDXGISwapChain
const DXGI_OBJECT_GET_PARENT: usize = 6;
const DXGI_DEVICE_GET_ADAPTER: usize = 7;
const FACTORY2_CREATE_FOR_COMPOSITION: usize = 24;
const SC_PRESENT: usize = 8;
const SC_GET_BUFFER: usize = 9;
const SC_RESIZE_BUFFERS: usize = 13;

const IID_IDXGIDEVICE: GUID = GUID::from_u128(0x54ec77fa_1377_44e6_8c32_88fd5f44c84c);
const IID_IDXGIFACTORY2: GUID = GUID::from_u128(0x50c83a1c_e072_4c48_87b0_3630fa36a6d0);
const IID_ID3D11TEXTURE2D: GUID = GUID::from_u128(0x6f15aaf2_d208_4e89_9ab4_489535d34f9c);

const DXGI_FORMAT_R32G32_FLOAT: u32 = 16;
const DXGI_FORMAT_R8G8B8A8_UNORM: u32 = 28;
const DXGI_FORMAT_R32_UINT: u32 = 42;
pub(crate) const DXGI_FORMAT_B8G8R8A8_UNORM: u32 = 87;
const DXGI_USAGE_RENDER_TARGET_OUTPUT: u32 = 0x20;
const DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL: u32 = 3;
const DXGI_ALPHA_MODE_PREMULTIPLIED: u32 = 1;
const D3D_DRIVER_TYPE_HARDWARE: u32 = 1;
const D3D_DRIVER_TYPE_WARP: u32 = 5;
const D3D11_CREATE_DEVICE_BGRA_SUPPORT: u32 = 0x20;
const D3D11_SDK_VERSION: u32 = 7;
const D3D11_USAGE_DEFAULT: u32 = 0;
const D3D11_USAGE_DYNAMIC: u32 = 2;
const D3D11_BIND_VERTEX_BUFFER: u32 = 0x1;
const D3D11_BIND_INDEX_BUFFER: u32 = 0x2;
const D3D11_BIND_CONSTANT_BUFFER: u32 = 0x4;
const D3D11_BIND_SHADER_RESOURCE: u32 = 0x8;
const D3D11_CPU_ACCESS_WRITE: u32 = 0x10000;
const D3D11_MAP_WRITE_DISCARD: u32 = 4;
const D3D11_INPUT_PER_VERTEX_DATA: u32 = 0;
const D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST: u32 = 4;
const D3D11_BLEND_ONE: u32 = 2;
const D3D11_BLEND_INV_SRC_ALPHA: u32 = 6;
const D3D11_BLEND_INV_DEST_ALPHA: u32 = 8;
const D3D11_BLEND_OP_ADD: u32 = 1;
const D3D11_COLOR_WRITE_ENABLE_ALL: u8 = 0xf;
const D3D11_FILL_SOLID: u32 = 3;
const D3D11_CULL_NONE: u32 = 1;
const D3D11_FILTER_MIN_MAG_MIP_POINT: u32 = 0;
const D3D11_FILTER_MIN_MAG_MIP_LINEAR: u32 = 0x15;
const D3D11_TEXTURE_ADDRESS_CLAMP: u32 = 3;
const D3D11_COMPARISON_NEVER: u32 = 1;
const D3DCOMPILE_OPTIMIZATION_LEVEL3: u32 = 1 << 15;

/// Swap chains grow in steps of this many pixels, so resizing Discord's
/// window doesn't reallocate them on every frame.
const GROW_STEP: u32 = 256;

const SHADER: &str = r#"
cbuffer Screen : register(b0) { float2 screen_points; float2 unused; };
struct VsIn { float2 pos : POSITION; float2 uv : TEXCOORD0; float4 color : COLOR0; };
struct VsOut { float4 pos : SV_POSITION; float2 uv : TEXCOORD0; float4 color : COLOR0; };
VsOut vs_main(VsIn i) {
    VsOut o;
    o.pos = float4(2.0 * i.pos.x / screen_points.x - 1.0, 1.0 - 2.0 * i.pos.y / screen_points.y, 0.0, 1.0);
    o.uv = i.uv;
    o.color = i.color;
    return o;
}
Texture2D tex : register(t0);
SamplerState samp : register(s0);
float4 ps_main(VsOut i) : SV_TARGET { return i.color * tex.Sample(samp, i.uv); }
"#;

#[repr(C)]
struct BufferDesc {
    byte_width: u32,
    usage: u32,
    bind_flags: u32,
    cpu_access: u32,
    misc: u32,
    stride: u32,
}

#[repr(C)]
struct SubresourceData {
    sys_mem: *const c_void,
    pitch: u32,
    slice_pitch: u32,
}

#[repr(C)]
pub(crate) struct Texture2dDesc {
    pub width: u32,
    pub height: u32,
    pub mip_levels: u32,
    pub array_size: u32,
    pub format: u32,
    pub sample_count: u32,
    pub sample_quality: u32,
    pub usage: u32,
    pub bind_flags: u32,
    pub cpu_access: u32,
    pub misc: u32,
}

#[repr(C)]
struct InputElementDesc {
    semantic: *const u8,
    semantic_index: u32,
    format: u32,
    slot: u32,
    offset: u32,
    class: u32,
    step_rate: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RenderTargetBlendDesc {
    enable: i32,
    src: u32,
    dst: u32,
    op: u32,
    src_alpha: u32,
    dst_alpha: u32,
    op_alpha: u32,
    write_mask: u8,
}

#[repr(C)]
struct BlendDesc {
    alpha_to_coverage: i32,
    independent: i32,
    targets: [RenderTargetBlendDesc; 8],
}

#[repr(C)]
struct RasterizerDesc {
    fill: u32,
    cull: u32,
    front_ccw: i32,
    depth_bias: i32,
    depth_bias_clamp: f32,
    slope_scaled_depth_bias: f32,
    depth_clip: i32,
    scissor: i32,
    multisample: i32,
    antialiased_line: i32,
}

#[repr(C)]
struct SamplerDesc {
    filter: u32,
    address: [u32; 3],
    mip_lod_bias: f32,
    max_anisotropy: u32,
    comparison: u32,
    border: [f32; 4],
    min_lod: f32,
    max_lod: f32,
}

#[repr(C)]
struct Viewport {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    min_depth: f32,
    max_depth: f32,
}

#[repr(C)]
struct D3dBox {
    left: u32,
    top: u32,
    front: u32,
    right: u32,
    bottom: u32,
    back: u32,
}

#[repr(C)]
struct Mapped {
    data: *mut c_void,
    row_pitch: u32,
    depth_pitch: u32,
}

#[repr(C)]
struct SwapChainDesc1 {
    width: u32,
    height: u32,
    format: u32,
    stereo: i32,
    sample_count: u32,
    sample_quality: u32,
    buffer_usage: u32,
    buffer_count: u32,
    scaling: u32,
    swap_effect: u32,
    alpha_mode: u32,
    flags: u32,
}

/// A Direct3D 11 device of Cinder's own, and its immediate context.
pub(crate) struct Gpu {
    pub device: Com,
    pub ctx: Com,
}

impl Gpu {
    /// On the default adapter, or WARP (software) if that fails.
    pub fn new() -> Result<Gpu, String> {
        type CreateDevice = unsafe extern "system" fn(
            Obj,
            u32,
            *mut c_void,
            u32,
            *const u32,
            u32,
            u32,
            *mut Obj,
            *mut u32,
            *mut Obj,
        ) -> HRESULT;
        let create: CreateDevice =
            unsafe { std::mem::transmute(proc_address("d3d11.dll", b"D3D11CreateDevice\0")?) };
        let mut last = 0;
        for driver in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
            let (mut device, mut ctx): (Obj, Obj) = (std::ptr::null_mut(), std::ptr::null_mut());
            let hr = unsafe {
                create(
                    std::ptr::null_mut(),
                    driver,
                    std::ptr::null_mut(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    std::ptr::null(),
                    0,
                    D3D11_SDK_VERSION,
                    &mut device,
                    std::ptr::null_mut(),
                    &mut ctx,
                )
            };
            if hr >= 0 && !device.is_null() && !ctx.is_null() {
                return Ok(Gpu {
                    device: Com(device),
                    ctx: Com(ctx),
                });
            }
            unsafe {
                crate::com::release(device);
                crate::com::release(ctx);
            }
            last = hr;
        }
        Err(format!(
            "can't create a Direct3D 11 device ({:#010x})",
            last as u32
        ))
    }

    /// A render target view of `texture`.
    pub fn rtv(&self, texture: Obj) -> Result<Com, String> {
        let create: unsafe extern "system" fn(Obj, Obj, *const c_void, *mut Obj) -> HRESULT =
            unsafe { method(self.device.0, DEV_CREATE_RTV) };
        let mut rtv: Obj = std::ptr::null_mut();
        out(
            unsafe { create(self.device.0, texture, std::ptr::null(), &mut rtv) },
            rtv,
            "CreateRenderTargetView",
        )
    }

    pub fn create_texture(
        &self,
        desc: &Texture2dDesc,
        data: Option<(&[u8], u32)>,
    ) -> Result<Com, String> {
        let create: unsafe extern "system" fn(
            Obj,
            *const Texture2dDesc,
            *const SubresourceData,
            *mut Obj,
        ) -> HRESULT = unsafe { method(self.device.0, DEV_CREATE_TEXTURE2D) };
        let init = data.map(|(bytes, pitch)| SubresourceData {
            sys_mem: bytes.as_ptr().cast(),
            pitch,
            slice_pitch: 0,
        });
        let mut tex: Obj = std::ptr::null_mut();
        let hr = unsafe {
            create(
                self.device.0,
                desc,
                init.as_ref().map_or(std::ptr::null(), |i| i as *const _),
                &mut tex,
            )
        };
        out(hr, tex, "CreateTexture2D")
    }

    fn create_buffer(&self, desc: &BufferDesc, data: Option<&[u8]>) -> Result<Com, String> {
        let create: unsafe extern "system" fn(
            Obj,
            *const BufferDesc,
            *const SubresourceData,
            *mut Obj,
        ) -> HRESULT = unsafe { method(self.device.0, DEV_CREATE_BUFFER) };
        let init = data.map(|b| SubresourceData {
            sys_mem: b.as_ptr().cast(),
            pitch: 0,
            slice_pitch: 0,
        });
        let mut buf: Obj = std::ptr::null_mut();
        let hr = unsafe {
            create(
                self.device.0,
                desc,
                init.as_ref().map_or(std::ptr::null(), |i| i as *const _),
                &mut buf,
            )
        };
        out(hr, buf, "CreateBuffer")
    }
}

/// Shader bytecode for `entry` (`target` e.g. `vs_4_0`).
fn compile(entry: &[u8], target: &[u8]) -> Result<Com, String> {
    type D3DCompile = unsafe extern "system" fn(
        *const c_void,
        usize,
        *const u8,
        *const c_void,
        *mut c_void,
        *const u8,
        *const u8,
        u32,
        u32,
        *mut Obj,
        *mut Obj,
    ) -> HRESULT;
    let compile: D3DCompile =
        unsafe { std::mem::transmute(proc_address("d3dcompiler_47.dll", b"D3DCompile\0")?) };
    let (mut code, mut errors): (Obj, Obj) = (std::ptr::null_mut(), std::ptr::null_mut());
    let hr = unsafe {
        compile(
            SHADER.as_ptr().cast(),
            SHADER.len(),
            c"cinder-egui".as_ptr().cast(),
            std::ptr::null(),
            std::ptr::null_mut(),
            entry.as_ptr(),
            target.as_ptr(),
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            &mut errors,
        )
    };
    let errors = (!errors.is_null()).then(|| Com(errors));
    if hr < 0 || code.is_null() {
        let msg = errors
            .map(|e| String::from_utf8_lossy(unsafe { blob(&e) }).into_owned())
            .unwrap_or_default();
        return Err(format!(
            "can't compile Cinder's shader ({:#010x}): {}",
            hr as u32,
            msg.trim()
        ));
    }
    Ok(Com(code))
}

/// A blob's bytes.
///
/// # Safety
/// `b` is an `ID3DBlob`; the slice lives as long as it.
unsafe fn blob(b: &Com) -> &[u8] {
    let ptr: unsafe extern "system" fn(Obj) -> *const u8 = method(b.0, BLOB_POINTER);
    let size: unsafe extern "system" fn(Obj) -> usize = method(b.0, BLOB_SIZE);
    std::slice::from_raw_parts(ptr(b.0), size(b.0))
}

struct Buffer {
    buf: Com,
    capacity: usize,
}

struct Texture {
    tex: Com,
    srv: Com,
    size: [usize; 2],
    nearest: bool,
}

/// Paints egui's meshes into a render target.
pub(crate) struct Painter {
    pub gpu: Gpu,
    vs: Com,
    ps: Com,
    layout: Com,
    screen: Com,
    blend: Com,
    raster: Com,
    linear: Com,
    nearest: Com,
    vertices: Option<Buffer>,
    indices: Option<Buffer>,
    textures: HashMap<TextureId, Texture>,
}

impl Painter {
    pub fn new(gpu: Gpu) -> Result<Painter, String> {
        let dev = gpu.device.0;
        let vs_code = compile(b"vs_main\0", b"vs_4_0\0")?;
        let ps_code = compile(b"ps_main\0", b"ps_4_0\0")?;
        let (vs_bytes, ps_bytes) = unsafe { (blob(&vs_code), blob(&ps_code)) };
        unsafe {
            let create_vs: unsafe extern "system" fn(
                Obj,
                *const u8,
                usize,
                Obj,
                *mut Obj,
            ) -> HRESULT = method(dev, DEV_CREATE_VERTEX_SHADER);
            let mut vs: Obj = std::ptr::null_mut();
            let vs = out(
                create_vs(
                    dev,
                    vs_bytes.as_ptr(),
                    vs_bytes.len(),
                    std::ptr::null_mut(),
                    &mut vs,
                ),
                vs,
                "CreateVertexShader",
            )?;
            let create_ps: unsafe extern "system" fn(
                Obj,
                *const u8,
                usize,
                Obj,
                *mut Obj,
            ) -> HRESULT = method(dev, DEV_CREATE_PIXEL_SHADER);
            let mut ps: Obj = std::ptr::null_mut();
            let ps = out(
                create_ps(
                    dev,
                    ps_bytes.as_ptr(),
                    ps_bytes.len(),
                    std::ptr::null_mut(),
                    &mut ps,
                ),
                ps,
                "CreatePixelShader",
            )?;

            let element = |semantic: &'static [u8], format: u32, offset: usize| InputElementDesc {
                semantic: semantic.as_ptr(),
                semantic_index: 0,
                format,
                slot: 0,
                offset: offset as u32,
                class: D3D11_INPUT_PER_VERTEX_DATA,
                step_rate: 0,
            };
            let elements = [
                element(
                    b"POSITION\0",
                    DXGI_FORMAT_R32G32_FLOAT,
                    std::mem::offset_of!(epaint::Vertex, pos),
                ),
                element(
                    b"TEXCOORD\0",
                    DXGI_FORMAT_R32G32_FLOAT,
                    std::mem::offset_of!(epaint::Vertex, uv),
                ),
                element(
                    b"COLOR\0",
                    DXGI_FORMAT_R8G8B8A8_UNORM,
                    std::mem::offset_of!(epaint::Vertex, color),
                ),
            ];
            let create_layout: unsafe extern "system" fn(
                Obj,
                *const InputElementDesc,
                u32,
                *const u8,
                usize,
                *mut Obj,
            ) -> HRESULT = method(dev, DEV_CREATE_INPUT_LAYOUT);
            let mut layout: Obj = std::ptr::null_mut();
            let layout = out(
                create_layout(
                    dev,
                    elements.as_ptr(),
                    elements.len() as u32,
                    vs_bytes.as_ptr(),
                    vs_bytes.len(),
                    &mut layout,
                ),
                layout,
                "CreateInputLayout",
            )?;

            let screen = gpu.create_buffer(
                &BufferDesc {
                    byte_width: 16,
                    usage: D3D11_USAGE_DEFAULT,
                    bind_flags: D3D11_BIND_CONSTANT_BUFFER,
                    cpu_access: 0,
                    misc: 0,
                    stride: 0,
                },
                None,
            )?;

            // Premultiplied alpha, as egui produces it.
            let target = RenderTargetBlendDesc {
                enable: 1,
                src: D3D11_BLEND_ONE,
                dst: D3D11_BLEND_INV_SRC_ALPHA,
                op: D3D11_BLEND_OP_ADD,
                src_alpha: D3D11_BLEND_INV_DEST_ALPHA,
                dst_alpha: D3D11_BLEND_ONE,
                op_alpha: D3D11_BLEND_OP_ADD,
                write_mask: D3D11_COLOR_WRITE_ENABLE_ALL,
            };
            let desc = BlendDesc {
                alpha_to_coverage: 0,
                independent: 0,
                targets: [target; 8],
            };
            let create_blend: unsafe extern "system" fn(
                Obj,
                *const BlendDesc,
                *mut Obj,
            ) -> HRESULT = method(dev, DEV_CREATE_BLEND_STATE);
            let mut blend: Obj = std::ptr::null_mut();
            let blend = out(
                create_blend(dev, &desc, &mut blend),
                blend,
                "CreateBlendState",
            )?;

            let desc = RasterizerDesc {
                fill: D3D11_FILL_SOLID,
                cull: D3D11_CULL_NONE,
                front_ccw: 0,
                depth_bias: 0,
                depth_bias_clamp: 0.0,
                slope_scaled_depth_bias: 0.0,
                depth_clip: 0,
                scissor: 1,
                multisample: 0,
                antialiased_line: 0,
            };
            let create_raster: unsafe extern "system" fn(
                Obj,
                *const RasterizerDesc,
                *mut Obj,
            ) -> HRESULT = method(dev, DEV_CREATE_RASTERIZER_STATE);
            let mut raster: Obj = std::ptr::null_mut();
            let raster = out(
                create_raster(dev, &desc, &mut raster),
                raster,
                "CreateRasterizerState",
            )?;

            let sampler = |filter: u32| -> Result<Com, String> {
                let desc = SamplerDesc {
                    filter,
                    address: [D3D11_TEXTURE_ADDRESS_CLAMP; 3],
                    mip_lod_bias: 0.0,
                    max_anisotropy: 1,
                    comparison: D3D11_COMPARISON_NEVER,
                    border: [0.0; 4],
                    min_lod: 0.0,
                    max_lod: f32::MAX,
                };
                let create: unsafe extern "system" fn(
                    Obj,
                    *const SamplerDesc,
                    *mut Obj,
                ) -> HRESULT = method(dev, DEV_CREATE_SAMPLER_STATE);
                let mut s: Obj = std::ptr::null_mut();
                out(create(dev, &desc, &mut s), s, "CreateSamplerState")
            };
            let linear = sampler(D3D11_FILTER_MIN_MAG_MIP_LINEAR)?;
            let nearest = sampler(D3D11_FILTER_MIN_MAG_MIP_POINT)?;

            Ok(Painter {
                gpu,
                vs,
                ps,
                layout,
                screen,
                blend,
                raster,
                linear,
                nearest,
                vertices: None,
                indices: None,
                textures: HashMap::new(),
            })
        }
    }

    /// Apply egui's texture uploads (call before [`Self::paint`]).
    pub fn set_textures(&mut self, delta: &TexturesDelta) -> Result<(), String> {
        for (id, d) in &delta.set {
            let egui::ImageData::Color(image) = &d.image;
            let [w, h] = image.size;
            if w == 0 || h == 0 {
                continue;
            }
            let bytes: Vec<u8> = image.pixels.iter().flat_map(|c| c.to_array()).collect();
            let nearest = d.options.magnification == egui::TextureFilter::Nearest;
            match (d.pos, self.textures.get(id)) {
                (Some([x, y]), Some(t)) => {
                    if x + w > t.size[0] || y + h > t.size[1] {
                        return Err(format!("texture update outside {id:?}"));
                    }
                    let b = D3dBox {
                        left: x as u32,
                        top: y as u32,
                        front: 0,
                        right: (x + w) as u32,
                        bottom: (y + h) as u32,
                        back: 1,
                    };
                    unsafe {
                        let update: unsafe extern "system" fn(
                            Obj,
                            Obj,
                            u32,
                            *const D3dBox,
                            *const c_void,
                            u32,
                            u32,
                        ) = method(self.gpu.ctx.0, CTX_UPDATE_SUBRESOURCE);
                        update(
                            self.gpu.ctx.0,
                            t.tex.0,
                            0,
                            &b,
                            bytes.as_ptr().cast(),
                            (w * 4) as u32,
                            0,
                        );
                    }
                }
                (Some(_), None) => return Err(format!("partial update of unknown texture {id:?}")),
                (None, _) => {
                    let desc = Texture2dDesc {
                        width: w as u32,
                        height: h as u32,
                        mip_levels: 1,
                        array_size: 1,
                        format: DXGI_FORMAT_R8G8B8A8_UNORM,
                        sample_count: 1,
                        sample_quality: 0,
                        usage: D3D11_USAGE_DEFAULT,
                        bind_flags: D3D11_BIND_SHADER_RESOURCE,
                        cpu_access: 0,
                        misc: 0,
                    };
                    let tex = self
                        .gpu
                        .create_texture(&desc, Some((&bytes, (w * 4) as u32)))?;
                    let create_srv: unsafe extern "system" fn(
                        Obj,
                        Obj,
                        *const c_void,
                        *mut Obj,
                    ) -> HRESULT = unsafe { method(self.gpu.device.0, DEV_CREATE_SRV) };
                    let mut srv: Obj = std::ptr::null_mut();
                    let srv = out(
                        unsafe { create_srv(self.gpu.device.0, tex.0, std::ptr::null(), &mut srv) },
                        srv,
                        "CreateShaderResourceView",
                    )?;
                    self.textures.insert(
                        *id,
                        Texture {
                            tex,
                            srv,
                            size: [w, h],
                            nearest,
                        },
                    );
                }
            }
        }
        Ok(())
    }

    /// Drop textures egui is done with (call after [`Self::paint`]).
    pub fn free_textures(&mut self, delta: &TexturesDelta) {
        for id in &delta.free {
            self.textures.remove(id);
        }
    }

    /// Clear `rtv`'s top-left `size` pixels to `clear` and draw `prims` there.
    pub fn paint(
        &mut self,
        rtv: Obj,
        size: (u32, u32),
        pixels_per_point: f32,
        clear: [f32; 4],
        prims: &[ClippedPrimitive],
    ) -> Result<(), String> {
        let ctx = self.gpu.ctx.0;
        let (w, h) = (size.0.max(1), size.1.max(1));
        let meshes: Vec<(&egui::Rect, &epaint::Mesh)> = prims
            .iter()
            .filter_map(|p| match &p.primitive {
                epaint::Primitive::Mesh(m) if !m.indices.is_empty() => Some((&p.clip_rect, m)),
                _ => None,
            })
            .collect();
        let vertex_count: usize = meshes.iter().map(|(_, m)| m.vertices.len()).sum();
        let index_count: usize = meshes.iter().map(|(_, m)| m.indices.len()).sum();
        let vsize = std::mem::size_of::<epaint::Vertex>();
        unsafe {
            let clear_rtv: unsafe extern "system" fn(Obj, Obj, *const [f32; 4]) =
                method(ctx, CTX_CLEAR_RTV);
            clear_rtv(ctx, rtv, &clear);
            if meshes.is_empty() {
                return Ok(());
            }
            let vbuf = Self::ensure_buffer(
                &self.gpu,
                &mut self.vertices,
                vertex_count * vsize,
                D3D11_BIND_VERTEX_BUFFER,
            )?;
            let ibuf = Self::ensure_buffer(
                &self.gpu,
                &mut self.indices,
                index_count * 4,
                D3D11_BIND_INDEX_BUFFER,
            )?;
            let map: unsafe extern "system" fn(Obj, Obj, u32, u32, u32, *mut Mapped) -> HRESULT =
                method(ctx, CTX_MAP);
            let unmap: unsafe extern "system" fn(Obj, Obj, u32) = method(ctx, CTX_UNMAP);
            let mut m = Mapped {
                data: std::ptr::null_mut(),
                row_pitch: 0,
                depth_pitch: 0,
            };
            check(
                map(ctx, vbuf, 0, D3D11_MAP_WRITE_DISCARD, 0, &mut m),
                "Map (vertices)",
            )?;
            let mut at = m.data.cast::<u8>();
            for (_, mesh) in &meshes {
                std::ptr::copy_nonoverlapping(
                    mesh.vertices.as_ptr().cast::<u8>(),
                    at,
                    mesh.vertices.len() * vsize,
                );
                at = at.add(mesh.vertices.len() * vsize);
            }
            unmap(ctx, vbuf, 0);
            check(
                map(ctx, ibuf, 0, D3D11_MAP_WRITE_DISCARD, 0, &mut m),
                "Map (indices)",
            )?;
            let mut at = m.data.cast::<u32>();
            for (_, mesh) in &meshes {
                std::ptr::copy_nonoverlapping(mesh.indices.as_ptr(), at, mesh.indices.len());
                at = at.add(mesh.indices.len());
            }
            unmap(ctx, ibuf, 0);

            let screen = [
                w as f32 / pixels_per_point,
                h as f32 / pixels_per_point,
                0.0,
                0.0,
            ];
            let update: unsafe extern "system" fn(
                Obj,
                Obj,
                u32,
                *const D3dBox,
                *const c_void,
                u32,
                u32,
            ) = method(ctx, CTX_UPDATE_SUBRESOURCE);
            update(
                ctx,
                self.screen.0,
                0,
                std::ptr::null(),
                screen.as_ptr().cast(),
                0,
                0,
            );

            method::<unsafe extern "system" fn(Obj, u32, *const Obj, Obj)>(
                ctx,
                CTX_OM_SET_RENDER_TARGETS,
            )(ctx, 1, &rtv, std::ptr::null_mut());
            let vp = Viewport {
                x: 0.0,
                y: 0.0,
                w: w as f32,
                h: h as f32,
                min_depth: 0.0,
                max_depth: 1.0,
            };
            method::<unsafe extern "system" fn(Obj, u32, *const Viewport)>(
                ctx,
                CTX_RS_SET_VIEWPORTS,
            )(ctx, 1, &vp);
            method::<unsafe extern "system" fn(Obj, Obj)>(ctx, CTX_RS_SET_STATE)(
                ctx,
                self.raster.0,
            );
            method::<unsafe extern "system" fn(Obj, Obj, *const [f32; 4], u32)>(
                ctx,
                CTX_OM_SET_BLEND_STATE,
            )(ctx, self.blend.0, &[0.0; 4], u32::MAX);
            method::<unsafe extern "system" fn(Obj, Obj)>(ctx, CTX_IA_SET_INPUT_LAYOUT)(
                ctx,
                self.layout.0,
            );
            method::<unsafe extern "system" fn(Obj, u32)>(ctx, CTX_IA_SET_PRIMITIVE_TOPOLOGY)(
                ctx,
                D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
            );
            let stride = vsize as u32;
            let offset = 0u32;
            method::<unsafe extern "system" fn(Obj, u32, u32, *const Obj, *const u32, *const u32)>(
                ctx,
                CTX_IA_SET_VERTEX_BUFFERS,
            )(ctx, 0, 1, &vbuf, &stride, &offset);
            method::<unsafe extern "system" fn(Obj, Obj, u32, u32)>(ctx, CTX_IA_SET_INDEX_BUFFER)(
                ctx,
                ibuf,
                DXGI_FORMAT_R32_UINT,
                0,
            );
            method::<unsafe extern "system" fn(Obj, Obj, *const Obj, u32)>(ctx, CTX_VS_SET_SHADER)(
                ctx,
                self.vs.0,
                std::ptr::null(),
                0,
            );
            method::<unsafe extern "system" fn(Obj, u32, u32, *const Obj)>(
                ctx,
                CTX_VS_SET_CONSTANT_BUFFERS,
            )(ctx, 0, 1, &self.screen.0);
            method::<unsafe extern "system" fn(Obj, Obj, *const Obj, u32)>(ctx, CTX_PS_SET_SHADER)(
                ctx,
                self.ps.0,
                std::ptr::null(),
                0,
            );
            let set_srv: unsafe extern "system" fn(Obj, u32, u32, *const Obj) =
                method(ctx, CTX_PS_SET_SHADER_RESOURCES);
            let set_sampler: unsafe extern "system" fn(Obj, u32, u32, *const Obj) =
                method(ctx, CTX_PS_SET_SAMPLERS);
            let scissor: unsafe extern "system" fn(Obj, u32, *const RECT) =
                method(ctx, CTX_RS_SET_SCISSOR_RECTS);
            let draw: unsafe extern "system" fn(Obj, u32, u32, i32) = method(ctx, CTX_DRAW_INDEXED);

            let (mut first_index, mut base_vertex) = (0u32, 0i32);
            for (clip, mesh) in &meshes {
                let (n, v) = (mesh.indices.len() as u32, mesh.vertices.len() as i32);
                let r = scissor_px(clip, pixels_per_point, (w, h));
                if let (Some(r), Some(t)) = (r, self.textures.get(&mesh.texture_id)) {
                    scissor(ctx, 1, &r);
                    set_srv(ctx, 0, 1, &t.srv.0);
                    set_sampler(
                        ctx,
                        0,
                        1,
                        if t.nearest {
                            &self.nearest.0
                        } else {
                            &self.linear.0
                        },
                    );
                    draw(ctx, n, first_index, base_vertex);
                }
                first_index += n;
                base_vertex += v;
            }
            // Don't keep the target bound past this frame.
            let none: Obj = std::ptr::null_mut();
            method::<unsafe extern "system" fn(Obj, u32, *const Obj, Obj)>(
                ctx,
                CTX_OM_SET_RENDER_TARGETS,
            )(ctx, 1, &none, std::ptr::null_mut());
        }
        Ok(())
    }

    /// The buffer in `slot`, (re)made big enough for `bytes`.
    fn ensure_buffer(
        gpu: &Gpu,
        slot: &mut Option<Buffer>,
        bytes: usize,
        bind: u32,
    ) -> Result<Obj, String> {
        if slot.as_ref().is_none_or(|b| b.capacity < bytes) {
            let capacity = bytes.next_power_of_two().max(64 * 1024);
            let desc = BufferDesc {
                byte_width: capacity as u32,
                usage: D3D11_USAGE_DYNAMIC,
                bind_flags: bind,
                cpu_access: D3D11_CPU_ACCESS_WRITE,
                misc: 0,
                stride: 0,
            };
            *slot = Some(Buffer {
                buf: gpu.create_buffer(&desc, None)?,
                capacity,
            });
        }
        Ok(slot
            .as_ref()
            .map(|b| b.buf.0)
            .unwrap_or(std::ptr::null_mut()))
    }
}

/// A clip rectangle in points as a scissor rectangle in pixels, inside the
/// target; `None` when nothing of it is.
fn scissor_px(clip: &egui::Rect, pixels_per_point: f32, (w, h): (u32, u32)) -> Option<RECT> {
    let px = |v: f32, max: u32| (v * pixels_per_point).round().clamp(0.0, max as f32) as i32;
    let r = RECT {
        left: px(clip.min.x, w),
        top: px(clip.min.y, h),
        right: px(clip.max.x, w),
        bottom: px(clip.max.y, h),
    };
    (r.left < r.right && r.top < r.bottom).then_some(r)
}

/// A swap chain for DirectComposition, on Cinder's device: the content of
/// the visual Cinder adds to Discord's window.
pub(crate) struct SwapTarget {
    pub chain: Com,
    /// The buffers' size; at least what's drawn.
    pub size: (u32, u32),
}

impl SwapTarget {
    pub fn new(gpu: &Gpu, w: u32, h: u32) -> Result<SwapTarget, String> {
        let size = grown(w, h, (0, 0));
        unsafe {
            let dxgi =
                query(gpu.device.0, &IID_IDXGIDEVICE).ok_or("the device isn't a DXGI device")?;
            let get_adapter: unsafe extern "system" fn(Obj, *mut Obj) -> HRESULT =
                method(dxgi.0, DXGI_DEVICE_GET_ADAPTER);
            let mut adapter: Obj = std::ptr::null_mut();
            let adapter = out(get_adapter(dxgi.0, &mut adapter), adapter, "GetAdapter")?;
            let get_parent: unsafe extern "system" fn(Obj, *const GUID, *mut Obj) -> HRESULT =
                method(adapter.0, DXGI_OBJECT_GET_PARENT);
            let mut factory: Obj = std::ptr::null_mut();
            let factory = out(
                get_parent(adapter.0, &IID_IDXGIFACTORY2, &mut factory),
                factory,
                "GetParent (factory)",
            )?;
            let desc = SwapChainDesc1 {
                width: size.0,
                height: size.1,
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                stereo: 0,
                sample_count: 1,
                sample_quality: 0,
                buffer_usage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                buffer_count: 2,
                scaling: 0, // DXGI_SCALING_STRETCH, the only one composition allows
                swap_effect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                alpha_mode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                flags: 0,
            };
            let create: unsafe extern "system" fn(
                Obj,
                Obj,
                *const SwapChainDesc1,
                Obj,
                *mut Obj,
            ) -> HRESULT = method(factory.0, FACTORY2_CREATE_FOR_COMPOSITION);
            let mut chain: Obj = std::ptr::null_mut();
            let chain = out(
                create(
                    factory.0,
                    gpu.device.0,
                    &desc,
                    std::ptr::null_mut(),
                    &mut chain,
                ),
                chain,
                "CreateSwapChainForComposition",
            )?;
            Ok(SwapTarget { chain, size })
        }
    }

    /// Make the buffers at least `w`×`h`. True if they were remade.
    pub fn ensure(&mut self, w: u32, h: u32) -> Result<bool, String> {
        if w <= self.size.0 && h <= self.size.1 {
            return Ok(false);
        }
        let size = grown(w, h, self.size);
        let resize: unsafe extern "system" fn(Obj, u32, u32, u32, u32, u32) -> HRESULT =
            unsafe { method(self.chain.0, SC_RESIZE_BUFFERS) };
        check(
            unsafe { resize(self.chain.0, 0, size.0, size.1, 0, 0) },
            "ResizeBuffers",
        )?;
        self.size = size;
        Ok(true)
    }

    /// A render target view of the buffer to draw next. Drop it before
    /// [`Self::ensure`].
    pub fn back_buffer(&self, gpu: &Gpu) -> Result<Com, String> {
        let get_buffer: unsafe extern "system" fn(Obj, u32, *const GUID, *mut Obj) -> HRESULT =
            unsafe { method(self.chain.0, SC_GET_BUFFER) };
        let mut tex: Obj = std::ptr::null_mut();
        let tex = out(
            unsafe { get_buffer(self.chain.0, 0, &IID_ID3D11TEXTURE2D, &mut tex) },
            tex,
            "GetBuffer",
        )?;
        gpu.rtv(tex.0)
    }

    pub fn present(&self) -> Result<(), String> {
        let present: unsafe extern "system" fn(Obj, u32, u32) -> HRESULT =
            unsafe { method(self.chain.0, SC_PRESENT) };
        check(unsafe { present(self.chain.0, 1, 0) }, "Present")
    }
}

/// Buffer size for drawing `w`×`h`, never smaller than `now`.
fn grown(w: u32, h: u32, now: (u32, u32)) -> (u32, u32) {
    let up = |v: u32| v.max(1).div_ceil(GROW_STEP) * GROW_STEP;
    (up(w).max(now.0), up(h).max(now.1))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const CTX_COPY_RESOURCE: usize = 47;
    const D3D11_USAGE_STAGING: u32 = 3;
    const D3D11_BIND_RENDER_TARGET: u32 = 0x20;
    const D3D11_CPU_ACCESS_READ: u32 = 0x20000;
    const D3D11_MAP_READ: u32 = 1;

    /// BGRA pixels of a `w`×`h` B8G8R8A8 texture, row by row.
    pub(crate) unsafe fn read_back(gpu: &Gpu, texture: Obj, w: u32, h: u32) -> Vec<[u8; 4]> {
        let desc = Texture2dDesc {
            width: w,
            height: h,
            mip_levels: 1,
            array_size: 1,
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            sample_count: 1,
            sample_quality: 0,
            usage: D3D11_USAGE_STAGING,
            bind_flags: 0,
            cpu_access: D3D11_CPU_ACCESS_READ,
            misc: 0,
        };
        let staging = gpu.create_texture(&desc, None).unwrap();
        let ctx = gpu.ctx.0;
        method::<unsafe extern "system" fn(Obj, Obj, Obj)>(ctx, CTX_COPY_RESOURCE)(
            ctx, staging.0, texture,
        );
        let mut m = Mapped {
            data: std::ptr::null_mut(),
            row_pitch: 0,
            depth_pitch: 0,
        };
        let map: unsafe extern "system" fn(Obj, Obj, u32, u32, u32, *mut Mapped) -> HRESULT =
            method(ctx, CTX_MAP);
        assert!(map(ctx, staging.0, 0, D3D11_MAP_READ, 0, &mut m) >= 0);
        let mut px = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            for x in 0..w {
                let p = m.data.cast::<u8>().add((y * m.row_pitch + x * 4) as usize);
                px.push([*p, *p.add(1), *p.add(2), *p.add(3)]);
            }
        }
        method::<unsafe extern "system" fn(Obj, Obj, u32)>(ctx, CTX_UNMAP)(ctx, staging.0, 0);
        px
    }

    fn render_target(gpu: &Gpu, w: u32, h: u32) -> Com {
        let desc = Texture2dDesc {
            width: w,
            height: h,
            mip_levels: 1,
            array_size: 1,
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            sample_count: 1,
            sample_quality: 0,
            usage: D3D11_USAGE_DEFAULT,
            bind_flags: D3D11_BIND_RENDER_TARGET,
            cpu_access: 0,
            misc: 0,
        };
        gpu.create_texture(&desc, None).unwrap()
    }

    /// One egui frame of `w`×`h` pixels at `ppp`, painted by `paint`.
    fn frame(
        ctx: &egui::Context,
        w: u32,
        h: u32,
        ppp: f32,
        paint: impl FnMut(&egui::Context),
    ) -> egui::FullOutput {
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(w as f32 / ppp, h as f32 / ppp),
            )),
            ..Default::default()
        };
        input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(ppp);
        ctx.run(input, paint)
    }

    #[test]
    fn paints_shapes_text_and_clips() {
        let (w, h, ppp) = (200u32, 100u32, 2.0f32);
        let mut painter = Painter::new(Gpu::new().unwrap()).unwrap();
        let target = render_target(&painter.gpu, w, h);
        let rtv = painter.gpu.rtv(target.0).unwrap();
        let ctx = egui::Context::default();
        let red = egui::Color32::from_rgb(0xff, 0, 0);
        let half_blue = egui::Color32::from_rgba_unmultiplied(0, 0, 0xff, 128);
        let out = frame(&ctx, w, h, ppp, |ctx| {
            let p = ctx.layer_painter(egui::LayerId::background());
            // Points: the target is 100×50 points.
            p.rect_filled(
                egui::Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(20.0, 10.0)),
                0.0,
                red,
            );
            p.rect_filled(
                egui::Rect::from_min_size(egui::pos2(40.0, 10.0), egui::vec2(20.0, 10.0)),
                0.0,
                half_blue,
            );
            // Clipped away except for its left half.
            p.with_clip_rect(egui::Rect::from_min_max(
                egui::pos2(0.0, 0.0),
                egui::pos2(75.0, 50.0),
            ))
            .rect_filled(
                egui::Rect::from_min_size(egui::pos2(70.0, 10.0), egui::vec2(10.0, 10.0)),
                0.0,
                red,
            );
            p.text(
                egui::pos2(10.0, 30.0),
                egui::Align2::LEFT_TOP,
                "Cinder",
                egui::FontId::proportional(14.0),
                egui::Color32::WHITE,
            );
        });
        painter.set_textures(&out.textures_delta).unwrap();
        let prims = ctx.tessellate(out.shapes, out.pixels_per_point);
        let clear = [0.0, 1.0, 0.0, 1.0];
        painter.paint(rtv.0, (w, h), ppp, clear, &prims).unwrap();
        painter.free_textures(&out.textures_delta);
        let px = unsafe { read_back(&painter.gpu, target.0, w, h) };
        let at = |x: u32, y: u32| px[(y * w + x) as usize];
        assert_eq!(at(1, 1), [0, 0xff, 0, 0xff], "cleared (BGRA)");
        assert_eq!(
            at(40, 30),
            [0, 0, 0xff, 0xff],
            "red rect at points 10..30 → pixels 20..60"
        );
        // Half-transparent blue over green, premultiplied.
        let b = at(100, 30);
        assert!(b[0] > 100 && b[1] > 100 && b[2] < 10, "blended {b:?}");
        assert_eq!(at(155, 30), [0, 0xff, 0, 0xff], "clipped part not drawn");
        assert_eq!(at(145, 30), [0, 0, 0xff, 0xff], "unclipped part drawn");
        // The text uses the font texture: some pixels under it are light.
        let lit = (60..90)
            .flat_map(|y| (20..120).map(move |x| (x, y)))
            .filter(|&(x, y)| at(x, y)[1] > 0xf0 && at(x, y)[0] > 0x80)
            .count();
        assert!(lit > 20, "text drawn ({lit} light pixels)");
    }

    #[test]
    fn swap_target_grows_in_steps_and_presents() {
        let gpu = Gpu::new().unwrap();
        let mut target = SwapTarget::new(&gpu, 300, 200).unwrap();
        assert_eq!(target.size, (512, 256));
        assert!(!target.ensure(500, 250).unwrap());
        assert!(target.ensure(600, 100).unwrap());
        assert_eq!(target.size, (768, 256));
        let rtv = target.back_buffer(&gpu).unwrap();
        let clear: unsafe extern "system" fn(Obj, Obj, *const [f32; 4]) =
            unsafe { method(gpu.ctx.0, CTX_CLEAR_RTV) };
        unsafe { clear(gpu.ctx.0, rtv.0, &[1.0, 0.0, 0.0, 1.0]) };
        drop(rtv);
        target.present().unwrap();
        assert_eq!(grown(1, 1, (0, 0)), (256, 256));
    }

    #[test]
    fn scissor_is_in_pixels_and_inside_the_target() {
        let r = scissor_px(
            &egui::Rect::from_min_max(egui::pos2(-5.0, 2.0), egui::pos2(60.0, 10.0)),
            2.0,
            (100, 100),
        )
        .unwrap();
        assert_eq!((r.left, r.top, r.right, r.bottom), (0, 4, 100, 20));
        assert!(scissor_px(
            &egui::Rect::from_min_max(egui::pos2(60.0, 0.0), egui::pos2(70.0, 10.0)),
            2.0,
            (100, 100)
        )
        .is_none());
    }
}
