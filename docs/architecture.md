# 架构与数据流

<p align="left">
  <strong>简体中文</strong> · <a href="en/architecture.md">English</a>
</p>

## 设计目标

Purivox 将交互外壳与数字信号处理核心彻底解耦：

- **纯 Rust 核心引擎（`crates/purivox-dsp`）**：不依赖任何 UI 或 NSH 框架，完整实现音频解码、重采样、倍速估计、指纹匹配、时间线编辑、双引擎参考对消、音频下载缓存与同步多轨播放。
- **薄 FFI 桥接（`ext/purivox-native`）**：通过 NSH `#[native_module("purivox-native")]` 将核心能力暴露为带完整 TypeScript 类型声明（自动生成 `.nsh/types/purivox-native.d.ts`）的原生模块。
- **独立原生 CLI（`crates/purivox-cli`）**：直接链接 `purivox-dsp`，不依赖任何图形运行时，用于批处理、自检与算法评测基准。
- **NSH 多平台界面（`src/` + `App.tsx`）**：基于 Native Shell (NSH) 与自研 Shadcn 风格组件库构建，单一 TSX 代码库编译运行于 Linux、macOS、Windows 桌面端及 Web 目标。

## 分层架构

```text
App.tsx                         应用入口：<Window id="main">、ErrorBoundary、ToastStack
src/app/                        应用外壳：AppShell、原生 AppMenu、全局 shortcuts、导航状态
src/features/                   业务功能模块（互不导入、不直接导入 nsh/base）
├── home/                       启动首页（品牌标识、拖放/选择舞台录音、三步心智模型）
├── reference-removal/          垫音消除工作室（InputsPanel、ParamsPanel、StatusBar、
│                               TimelineInspector、PreviewDeck、TelemetryStrip、studioStore）
└── settings/                   系统设置（语言、外观、浏览器 Cookie、日志级别、更新检查）
src/shared/                     共享层：全局 signals/storage、命令注册表、五语言 i18n、
                                格式化工具、native.ts 桥接封装、DownloadDialog
src/ui/                         Shadcn 风格语义组件库（封装 nsh/base）与动效令牌

ext/purivox-native/             NSH 原生模块（独立 Cargo workspace，路径依赖 purivox-dsp）
crates/purivox-dsp/             纯 Rust DSP 与领域引擎（shared / reference_removal / fetch_audio / playback）
crates/purivox-cli/             独立原生命令行二进制（purivox）
```

依赖方向严格自顶向下：

```mermaid
flowchart LR
    entry["App.tsx"] --> app["src/app"]
    app --> features["src/features/*"]
    app --> shared["src/shared"]
    features --> shared
    features --> ui["src/ui"]
    shared --> ui
    ui --> nsh["nsh / nsh/base"]
    shared --> native["ext/purivox-native"]
    native --> dsp["crates/purivox-dsp"]
    cli["crates/purivox-cli"] --> dsp
```

### 架构边界门禁

前端边界由 `scripts/check-architecture.mjs`（`bun run arch`）静态解析所有 `.ts`/`.tsx` 导入并强制执行：

- `src/ui/` 仅依赖 `nsh`、`nsh/base` 与同层 `src/ui/`，严禁导入 `shared`、`features/*`、`app` 或 `App.tsx`；
- `src/shared/` 可导入 `src/ui/` 与 `purivox-native`，严禁导入 `features/*`、`app` 或 `App.tsx`；
- `src/features/<name>/` 之间严禁相互导入，且**严禁直接导入 `nsh/base` 交互控件**（所有交互控件须经 `src/ui/` 语义封装）；
- `src/app/` 严禁反向导入 `App.tsx`。

Rust 侧由根 `Cargo.toml` 工作区隔离保障：`members = ["crates/purivox-dsp", "crates/purivox-cli"]`，`exclude = ["ext/purivox-native", ".nsh"]`。`purivox-dsp` 不引入任何 `nsh-*` 依赖，确保 `cargo test --workspace` 与 CLI 可独立编译运行；`ext/purivox-native` 维护独立 `[workspace]`，避免与 NSH 内部 `.nsh/rust/` 构建产生工作区冲突。

## 并发与任务执行模型

NSH 引擎线程负责响应 UI 事件与渲染，严禁执行耗时 CPU 或阻塞磁盘 I/O。

```mermaid
flowchart LR
    ui["NSH 界面 / studioStore"] -->|invoke| native["ext/purivox-native"]
    native -->|nsh_core::blocking| pool["工作线程 + Rayon 并行池"]
    pool -->|执行| pipeline["crates/purivox-dsp"]
    pool -->|unbounded_channel| bridge["引擎线程异步任务"]
    bridge -->|ProgressEvent| ui
    ui -->|JobHandle.cancel| token["CancellationToken (AtomicBool)"]
    token -.-> pipeline
```

1. **非阻塞调度**：`ext/purivox-native` 将所有音频探测、匹配、渲染、下载与波形计算放入 `nsh_core::blocking(...)` 执行，内部对消块计算再由 Rayon 并行分发至多核 CPU；
2. **结构化进度回传**：工作线程通过 `tokio::sync::mpsc::unbounded_channel` 推送携带未翻译文案键与参数的 `ProgressEvent { value, key, values }`，引擎线程回调前端更新响应式信号；
3. **协作式取消**：`CancellationToken` 底层为 `Arc<AtomicBool>`。前端持有 `JobHandle` 并响应 `Esc` 或取消按钮调用 `cancel()`；CLI 监听 `SIGINT`（`ctrlc`）置位同一标志；解码、重采样、匹配、拉伸、块对消与写出循环均定期检查并及时中止；
4. **持久挂载**：`StudioPage` 在切换至首页或设置页时通过隐藏保持挂载，不会中断运行中的任务或正在播放的 A/B 试听。

## 音频数据与内存管理

核心载体为 `crates/purivox-dsp/src/shared/audio/io.rs` 中的 `AudioData`，以平面 `f32`（`[channels][frames]`）组织声道样本：

- **统一解码**：采用纯 Rust `symphonia` 解码 WAV、FLAC、MP3、AAC/M4A、OGG/Vorbis、Opus、AIFF、WebM 等格式，并支持精确帧偏移的区间读取（`read_audio_range`）；
- **流式分块**：解码、统计、复制与写出统一按 `BLOCK_FRAMES = 262 144` 帧分块推进；
- **高精度重采样**：`audio/resample.rs` 基于 `rubato` 提供分块 Sinc 重采样（`ResampleStream` 与 `conform_rate`）；
- **内存映射与页释放**：桌面端长音频中间缓冲使用 `memmap2` 映射临时文件，并在阶段完成后通过 `madvise(MADV_DONTNEED)` 释放非活跃物理页；`wasm32` 目标下直接堆分配，避免虚拟文件系统二次拷贝；
- **原子 WAV 写出**：`hound` 写入同目录临时文件后执行原子替换，避免任务取消或异常时破坏目标文件。

## 零延迟同步 A/B/原音试听

`crates/purivox-dsp/src/playback/player.rs` 基于 `cpal` 实现无锁多轨同步播放器（经 `ext/purivox-native` 暴露为 `AudioPlayer`）：

- 同时挂载**原始舞台录音**、**现场人声**与**垫音**三条轨道；
- 共享同一采样帧播放游标，调用 `setActiveTrack(slot)` 在音频回调中即时切换读轨，实现零延迟、采样级对齐的 A/B/原音对比；
- 播放状态与时间位置同步驱动波形时间线上的实时播放头。

## 一条管线，双引擎架构

统一入口 `crates/purivox-dsp/src/reference_removal/engine.rs:run_isolation_job` 先执行音源匹配 `analyze_stage`，再按时长几何自动选择执行引擎：

```mermaid
flowchart TB
    input["舞台/现场录音 + 一份或多份歌曲音源"] --> match["音源匹配<br/>analyze_stage"]
    match --> choice{"时长几何判据"}
    choice -->|单音源且时长差 ≤ 1.0s (未手动编辑)| whole["整文件路径<br/>run_reference_job"]
    choice -->|多音源或局部匹配或已编辑时间线| stage["分段渲染<br/>render_stage_job"]
    whole --> out["PCM WAV 导出<br/>保持原录音采样率与位深"]
    stage --> out
```

- **整文件路径（`run_reference_job`）**：双声道化读取 → 重采样至录音采样率 → 全局倍速估计与 WSOLA 拉伸 → 粗对齐与 16 kHz 时钟漂移跟踪 → Lanczos-3 重采样 → Rayon 分块并行相干对消（46 ms / 93 ms 自适应窗、mid/side 掩码、-1 dBFS 峰值限幅）→ 统计与原子写出。
- **分段渲染路径（`render_stage_job`）**：复制原始录音至输出缓冲 → 逐个启用片段截取并重采样对应音源 → 片段倍速拉伸 → 窄带对齐门限校验下的漂移对齐 → 相干对消 → 50 ms 余弦交叉淡化混回（开启 `stack` 时对重叠区域逐层对消并累加垫音）→ 原子写出。未匹配区间原样保留现场音频。
- **导出规格保持**：输出采样率严格等于现场录音采样率；8/16-bit PCM 输出 16-bit WAV，24/32-bit PCM、浮点及有损格式输出 24-bit WAV，严禁无频谱增益的升采样。

## 响应式界面与设计系统

界面视觉与交互由根目录 [DESIGN.md](../DESIGN.md) 与 `theme.json` 统一约束：

- **语义令牌**：禁止在组件或业务代码中硬编码颜色值或任意像素字面量，全部使用 `theme.json` 定义的明暗语义令牌与 4 pt 间距刻度；
- **自适应断点**：
  - 最小桌面窗口 `480 × 520pt`；
  - 窗口宽度 `< 860pt` 时侧边导航栏自动由 `216pt` 折叠为 `56pt` 图标栏（亦可 `Mod+\` 手动切换）；
  - 工作室视图在 `>= 1024pt` 时采用双栏主从布局（`340pt` 左侧参数/音源栏 + 右侧状态/波形时间线/试听画布），`< 1024pt` 时自动堆叠为单栏滚动流；
  - `< 620pt` 时首页三步指引与窄容器自动切换为竖排。
- **统一命令与原生菜单**：全局命令定义于 `src/shared/commands.ts`，在 `src/app/shortcuts.ts` 绑定窗口快捷键，并在 `src/app/AppMenu.ts` 响应语言、主题与命令可用状态动态同步原生应用菜单。

## 多语言、配置与错误处理

- **五语言静态词库**：`src/shared/i18n/` 内置 `zh_cn`、`zh_tw`、`en_us`、`ja_jp`、`ko_kr` 五套静态 TypeScript 词库，零运行时网络拉取漂移；`zh_tw` 严格采用台湾正体术语。
- **配置持久化**：`src/shared/store.ts` 使用 NSH Storage 持久化语言、主题、日志级别、浏览器 Cookie 与更新检查偏好。
- **错误边界与退出码**：`crates/purivox-dsp/src/error.rs` 区分参数/文件校验错误、用户取消与系统 I/O 错误。CLI 分别返回退出码 `2`（校验/文件错误）、`130`（取消）、`1`（其他错误）；前端通过 `ErrorBoundary`、`Toast` 与内联表单校验状态反馈错误，不吞咽异常。
