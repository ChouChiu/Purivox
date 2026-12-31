# 多平台架构与原生 CLI

<p align="left">
  <strong>简体中文</strong> · <a href="en/web.md">English</a>
</p>

**浏览器端地址：<https://purivox.wwchun.top/>**

Purivox 彻底移除了旧版独立的 Python/PySide6 桌面端与 Pyodide/Vite 网页端双套实现，改为由单一 **Native Shell (NSH)** 应用与纯 **Rust 核心引擎（`crates/purivox-dsp`）**统一覆盖桌面端（Linux / macOS / Windows）、Web 目标以及独立原生命令行工具（`crates/purivox-cli`）。三者共享 100% 同一套 Rust DSP 算法实现，不存在任何双份实现或行为漂移。

## 平台矩阵与能力对比

| 运行形态 | 构建目标 | 渲染与外壳 | 内存模型 | 链接获取 (`yt-dlp`) | 同步 A/B 试听 |
|---|---|---|---|---|---|
| **Linux 桌面端** | `nsh package --target linux` (`.deb` / `.rpm` / `AppImage`) | 原生 GTK 4 窗口 + 自定义标题栏 + 原生菜单 | `memmap2` 临时文件 + `madvise` 页释放 | ✅ 支持（含浏览器 Cookie & 密钥环） | ✅ 无锁 `cpal` 零延迟切轨 |
| **macOS 桌面端** | `nsh package --target macos` (arm64 / x86_64) | 原生 AppKit 窗口 + 自定义标题栏 + 系统菜单栏 | `memmap2` 临时文件 + `madvise` 页释放 | ✅ 支持（含浏览器 Cookie） | ✅ 无锁 `cpal` 零延迟切轨 |
| **Windows 桌面端** | `nsh package --target windows` | 原生 Win32/WinUI 窗口 + 自定义标题栏 | `memmap2` 临时文件映射 | ✅ 支持（含浏览器 Cookie） | ✅ 无锁 `cpal` 零延迟切轨 |
| **Web 目标** | `nsh package --target web` | NSH Web 运行时（静态站点，纯本地计算） | `wasm32` 堆直接分配 | —（浏览器沙箱无本地子进程） | ✅ 浏览器音频输出 |
| **原生 CLI** | `cargo build --release -p purivox-cli` | 零 GUI 依赖的独立 `purivox` 二进制 | `memmap2` 临时文件 + `madvise` 页释放 | ✅ `purivox fetch` | — |

## 统一代码拓扑

```mermaid
flowchart TD
    tsx["NSH TSX 应用<br/>App.tsx + src/{app,features,shared,ui}"] --> ffi["ext/purivox-native<br/>#[native_module('purivox-native')]"]
    ffi --> dsp["crates/purivox-dsp<br/>纯 Rust 核心引擎"]
    cli["crates/purivox-cli<br/>独立原生 CLI (purivox)"] --> dsp
    tsx -.-> desktop["桌面目标<br/>Linux · macOS · Windows"]
    tsx -.-> web["Web 目标<br/>纯本地无后端部署"]
```

- **单一 UI 代码库**：`App.tsx` 与 `src/` 下的组件库、响应式布局（`480×520pt` 最小窗口、`860pt` 侧栏折叠、`1024pt` 双栏工作室）和五语言静态词库在桌面端与 Web 端完全复用；
- **统一原生契约**：`ext/purivox-native` 通过 `#[derive(JsObject)]` 与 `#[derive(PropEnum)]` 自动生成 `.nsh/types/purivox-native.d.ts`，确保 TypeScript 与 Rust 数据结构编译期强一致；
- **引擎线程隔离**：所有 DSP、磁盘 I/O 与子进程操作在 `nsh_core::blocking(...)` 中执行，内部块级对消通过 Rayon 并行，进度事件经无界通道回传至引擎线程。

## Web 目标适配细节

Web 目标（`wasm32-unknown-unknown`）保持纯本地静态部署（无任何后端服务器上传）：

1. **直接堆分配**：`wasm32` 环境下不存在主机文件系统的真实物理页映射，因此 `crates/purivox-dsp/src/shared/audio/io.rs` 在 `target_arch = "wasm32"` 分支直接分配平面 `Vec<f32>` 堆内存，避免虚拟文件系统二次拷贝；
2. **内存与文件尺寸考量**：受浏览器标签页内存上限约束，超长整场演唱会录音（如 1–2 小时多轨）仍建议使用桌面端或原生 CLI 处理，以充分利用 `memmap2` 分页与多核 Rayon 并行；
3. **跨平台功能裁剪**：依赖系统子进程的 `yt-dlp` 链接抓取仅在桌面端与 CLI 可用，核心参考对消、音源匹配、时间线编辑与波形预览在 Web 端完整提供。

## 独立原生命令行（`purivox-cli`）

`crates/purivox-cli` 直接链接 `crates/purivox-dsp`（使用 `clap` 与 `ctrlc`），零图形库依赖，适用于服务器批处理、脚本自动化、CI 冒烟测试及 DSP 回归评测：

```bash
# 参考对消（单音源 / 多音源 / 双轨 / 叠消）
purivox mr <stage> <source>... <out.wav> [--strength 75] [--sigma auto|1|3|8|16] [--align|--no-align] [--stack] [--tracks vocal|backing|both] [--lang zh_cn]

# YouTube / YouTube Music 链接下载与本地缓存
purivox fetch <url-or-query> [--music] [--limit 10] [--pick N] [--cookies-browser <browser>] [--out <dir>]
purivox fetch --list

# 端到端管线冒烟自检
purivox --selftest

# DSP 回归评测与分阶段性能基准
purivox eval
purivox bench
```

CLI 退出码约定：
- `0`：执行成功；
- `2`：输入校验失败（文件不存在、输出路径覆盖输入、参数越界、多音源全部未匹配等）；
- `130`：收到 `SIGINT`（`Ctrl+C`）触发协作式取消；
- `1`：其他未预期运行时错误。

## 本地运行与打包命令

```bash
# 桌面端开发运行
nsh run

# 桌面端 / Web 目标测试（带真实渲染与截图）
nsh test App.tsx --target linux
nsh test App.tsx --target web --browser /usr/bin/google-chrome-stable

# 打包各目标产物
nsh package --target linux --format deb        # 同时支持 rpm、appimage
nsh package --target macos
nsh package --target windows
nsh package --target web

# 构建发布版独立 CLI
cargo build --release -p purivox-cli
```
