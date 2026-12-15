//! `wgpu`/Vulkan 디바이스 초기화, 컴퓨트 파이프라인 캐싱, VRAM 예산 관리 및 명시적 회수.

use std::sync::{Arc, Mutex, OnceLock};

/// 로컬 6GB급 GPU에서도 피크 VRAM <= 1.5 GiB 이내를 보장하기 위한 단일 디스패치 차트 버퍼 상한(128 MiB).
pub const DEFAULT_DISPATCH_VRAM_CAP_BYTES: usize = 128 * 1024 * 1024;

pub struct GpuContext {
    pub adapter_info: wgpu::AdapterInfo,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub earley_bgl: wgpu::BindGroupLayout,
    pub earley_pipeline: wgpu::ComputePipeline,
    pub cyk_bgl: wgpu::BindGroupLayout,
    pub cyk_pipeline: wgpu::ComputePipeline,
    pub norm_sat_bgl: wgpu::BindGroupLayout,
    pub norm_sat_pipeline: wgpu::ComputePipeline,
    pub max_dispatch_bytes: usize,
}

impl GpuContext {
    /// 사용 가능한 하드웨어(또는 `KLAW_GPU_ALLOW_SOFTWARE=1` 시 소프트웨어) Vulkan/Metal/DX12 어댑터를 초기화한다.
    /// `KLAW_GPU_FORCE_CPU=1` 이거나 어댑터가 없으면 `None` 을 돌려주어 즉시 CPU 폴백하게 한다.
    pub fn try_new() -> Option<Arc<Self>> {
        if std::env::var("KLAW_GPU_FORCE_CPU").ok().as_deref() == Some("1") {
            return None;
        }
        let allow_sw = std::env::var("KLAW_GPU_ALLOW_SOFTWARE").ok().as_deref() == Some("1");
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN | wgpu::Backends::METAL | wgpu::Backends::DX12,
            ..Default::default()
        });

        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: None,
        }))?;

        let info = adapter.get_info();
        if !allow_sw && matches!(info.device_type, wgpu::DeviceType::Cpu) {
            return None;
        }

        let adapter_limits = adapter.limits();
        if adapter_limits.max_compute_workgroup_storage_size < 16_384
            || adapter_limits.max_storage_buffers_per_shader_stage < 6
        {
            return None;
        }

        let mut req_limits = wgpu::Limits::downlevel_defaults();
        req_limits.max_storage_buffers_per_shader_stage =
            adapter_limits.max_storage_buffers_per_shader_stage.min(8);
        req_limits.max_compute_workgroup_storage_size =
            adapter_limits.max_compute_workgroup_storage_size.min(32_768);
        req_limits.max_compute_invocations_per_workgroup =
            adapter_limits.max_compute_invocations_per_workgroup.min(256);
        req_limits.max_compute_workgroup_size_x =
            adapter_limits.max_compute_workgroup_size_x.min(256);
        req_limits.max_storage_buffer_binding_size = adapter_limits
            .max_storage_buffer_binding_size
            .min(256 * 1024 * 1024);
        req_limits.max_buffer_size = adapter_limits.max_buffer_size.min(512 * 1024 * 1024);

        let (device, queue) = pollster::block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: Some("klaw-gpu-device"),
                required_features: wgpu::Features::empty(),
                required_limits: req_limits.clone(),
                memory_hints: wgpu::MemoryHints::MemoryUsage,
            },
            None,
        ))
        .ok()?;

        let earley_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("klaw-earley-wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/earley.wgsl").into()),
        });
        let earley_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("klaw-earley-bgl"),
            entries: &[
                bgl_entry(0, wgpu::BufferBindingType::Uniform),
                bgl_entry(1, wgpu::BufferBindingType::Storage { read_only: true }),
                bgl_entry(2, wgpu::BufferBindingType::Storage { read_only: true }),
                bgl_entry(3, wgpu::BufferBindingType::Storage { read_only: true }),
                bgl_entry(4, wgpu::BufferBindingType::Storage { read_only: false }),
                bgl_entry(5, wgpu::BufferBindingType::Storage { read_only: false }),
                bgl_entry(6, wgpu::BufferBindingType::Storage { read_only: false }),
            ],
        });
        let earley_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("klaw-earley-pl"),
            bind_group_layouts: &[&earley_bgl],
            push_constant_ranges: &[],
        });
        let earley_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("klaw-earley-pipeline"),
            layout: Some(&earley_pl),
            module: &earley_shader,
            entry_point: Some("earley_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });

        let cyk_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("klaw-cyk-wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/cyk.wgsl").into()),
        });
        let cyk_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("klaw-cyk-bgl"),
            entries: &[
                bgl_entry(0, wgpu::BufferBindingType::Uniform),
                bgl_entry(1, wgpu::BufferBindingType::Storage { read_only: true }),
                bgl_entry(2, wgpu::BufferBindingType::Storage { read_only: true }),
                bgl_entry(3, wgpu::BufferBindingType::Storage { read_only: false }),
                bgl_entry(4, wgpu::BufferBindingType::Storage { read_only: false }),
            ],
        });
        let cyk_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("klaw-cyk-pl"),
            bind_group_layouts: &[&cyk_bgl],
            push_constant_ranges: &[],
        });
        let cyk_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("klaw-cyk-pipeline"),
            layout: Some(&cyk_pl),
            module: &cyk_shader,
            entry_point: Some("cyk_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });

        let norm_sat_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("klaw-norm-sat-wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/norm_sat.wgsl").into()),
        });
        let norm_sat_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("klaw-norm-sat-bgl"),
            entries: &[
                bgl_entry(0, wgpu::BufferBindingType::Uniform),
                bgl_entry(1, wgpu::BufferBindingType::Storage { read_only: true }),
                bgl_entry(2, wgpu::BufferBindingType::Storage { read_only: true }),
                bgl_entry(3, wgpu::BufferBindingType::Storage { read_only: false }),
            ],
        });
        let norm_sat_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("klaw-norm-sat-pl"),
            bind_group_layouts: &[&norm_sat_bgl],
            push_constant_ranges: &[],
        });
        let norm_sat_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("klaw-norm-sat-pipeline"),
            layout: Some(&norm_sat_pl),
            module: &norm_sat_shader,
            entry_point: Some("norm_sat_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });

        let max_dispatch_bytes = (req_limits.max_storage_buffer_binding_size as usize)
            .min(DEFAULT_DISPATCH_VRAM_CAP_BYTES);

        Some(Arc::new(Self {
            adapter_info: info,
            device,
            queue,
            earley_bgl,
            earley_pipeline,
            cyk_bgl,
            cyk_pipeline,
            norm_sat_bgl,
            norm_sat_pipeline,
            max_dispatch_bytes,
        }))
    }
}

fn bgl_entry(binding: u32, ty: wgpu::BufferBindingType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

static GLOBAL_CTX: OnceLock<Mutex<Option<Arc<GpuContext>>>> = OnceLock::new();

/// 프로세스 내 공유 GPU 컨텍스트를 가져오거나 초기화한다.
pub fn global_gpu_context() -> Option<Arc<GpuContext>> {
    let slot = GLOBAL_CTX.get_or_init(|| Mutex::new(None));
    let mut guard = slot.lock().ok()?;
    if let Some(ctx) = guard.as_ref() {
        return Some(Arc::clone(ctx));
    }
    let fresh = GpuContext::try_new()?;
    *guard = Some(Arc::clone(&fresh));
    Some(fresh)
}

/// `[5 sem]` / `[7 check]` 종료 후 `lake_*` 진입 전에 GPU 디바이스 및 호스트 스테이징 메모리를 명시적으로 해제한다 (`#456` Track `GPU-F` 연동).
pub fn release_global_gpu_context() -> bool {
    let Some(slot) = GLOBAL_CTX.get() else {
        return false;
    };
    let Ok(mut guard) = slot.lock() else {
        return false;
    };
    let existed = guard.take().is_some();
    existed
}
