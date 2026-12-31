# Purivox

<p align="left">
  <strong>简体中文</strong> · <a href="README_EN.md">English</a>
</p>

**[▶ 在浏览器中直接使用](https://purivox.wwchun.top/)**（NSH Web 构建，纯本地计算，音频不会上传至服务器）

Purivox 是一款面向舞台与现场录音的参考引导人声分离与垫音消除（Vocal Isolation）工具，基于 **Native Shell (NSH)** 与原生 **Rust DSP 引擎**（`purivox-dsp`）构建，提供原生桌面端（Linux / macOS / Windows）、Web 端以及独立原生命令行工具（`purivox`）。核心参考消音遵循统一的处理流程：输入一段**舞台/现场录音**，并提供录音中播放过的一份或多份**歌曲音源**，导出**现场人声**（消音结果）与/或**垫音**。

> **术语说明**：本文与界面中的**垫音（Backing）**指现场播放系统实际重放的那部分歌曲音源成分（包含音源中的垫唱人声），而非歌曲的纯伴奏（Accompaniment）。导出垫音轨时，系统会用估计出的现场传递特性重建歌曲音源，从而保留原曲音源的清晰度。

- **单音源模式**：自动对齐并消除该歌曲成分。当音源与录音时长基本一致（相差 1 秒以内）时，走整文件路径，在全时长执行全局倍速与时钟漂移校正；若仅覆盖录音局部，则在匹配区间内分段处理。
- **断点与加段**：自动逐段匹配同一音源，卡顿、删段或 dancebreak 后重新定位；没有可信匹配的区间完整保留现场原音。
- **多音源模式**：自动在长录音中定位各歌曲所在时间范围，并对各匹配片段分别执行消除。输入音源文件的顺序不影响定位结果。
- **多音源叠消**：开启「多音源叠消」后，同一时间段里的所有音源都会逐层消除，而不只保留匹配度最高的一路，用于现场同时播放了多轨垫音的场合。未匹配到的音源只列在「未识别」中，不阻止其余音源处理。

参考对消仅处理能被参考音源解释的重放音频成分，因此会保留音源中不存在的现场人声、讲话、观众互动与环境杂音。消除效果取决于参考音源的准确性；若录音存在严重削波、大混响、与音源编曲版本不一致或音源选择有误，处理质量会有所下降。

如需不依赖参考音源的两轨纯伴奏/人声分离，建议使用 [Ultimate Vocal Remover](https://github.com/Anjok07/ultimatevocalremovergui) 等基于神经网络的深度学习工具；Purivox 专注于基于参考信号的相干对消。

## 主要特性

- **原生多平台界面（NSH）**：基于 Native Shell (NSH) 与自研 Shadcn 风格语义设计系统构建，支持浅色、深色与跟随系统主题、自定义标题栏、原生应用菜单以及窄屏/宽屏自适应工作室布局。
- **原生 Rust DSP 引擎**：`crates/purivox-dsp` 以纯 Rust 实现完整的信号处理管线（Symphonia 解码、Rubato Sinc 重采样、RealFFT、WSOLA 倍速拉伸、Rayon 分块并行相干对消），桌面端、Web 端与原生 CLI 共享 100% 同一引擎。
- **零延迟 A/B/原音同步试听**：内置无锁多轨 `cpal` 播放器，在精确同一采样帧上即时切换**现场人声**、**垫音**与**原始现场录音**。
- **可视化波形与交互式时间线**：展示现场波形包络与各匹配片段（整曲 / 片段 / 未匹配 / 手动），支持点击跳转试听、表格内直接编辑起止范围、启用/跳过片段与手动补段。
- **高效内存管理**：长音频采用 `BLOCK_FRAMES`（262 144 帧）流式分块与内存映射临时文件（`memmap2` + `madvise`），配合协作式取消与原子化 WAV 写出。
- **真实规格输出**：导出 PCM WAV 严格沿用现场录音的原生采样率与对应位深（8/16-bit 输出 16-bit；24/32-bit 及有损输入输出 24-bit），不进行无实际频谱增益的升采样。
- **五语言即时切换**：内建简体中文、正體中文、English、日本語与 한국어静态词库，切换即时生效且同步更新原生菜单。
- **链接获取音源**：集成 `yt-dlp` 封装，支持 YouTube / YouTube Music 链接解析、关键词搜索、浏览器 Cookie 鉴权与本地视频 ID 去重缓存；并集成 `wrapper-lite`，使用安全保存的 `media-user-token` 搜索并下载 Apple Music 无损（ALAC）音源。
- **完整键盘工作流**：全局统一命令注册表与快捷键绑定，所有核心操作均可仅用键盘完成。

## 性能架构

`crates/purivox-dsp` 将原 Python/NumPy/SciPy 管线完整迁移至原生 Rust 实现：

- **分块并行**：Rayon 在多核上并行处理 ~45 秒对消窗口（≥2 秒 cos²/sin² 重叠拼接），不阻塞 NSH UI 线程。
- **低内存占用**：桌面端使用 `memmap2` 映射中间缓冲并主动释放非活跃页（`MADV_DONTNEED`）；无 Python/Qt 运行时常驻开销。
- **精确计算**：展开 2×2 / 3×3 Hermitian `LDL^H` 求解、O(N) 谱平滑、8192 相位 Lanczos-3 漂移重采样。

### 实测性能与回归指标（Rust `purivox-dsp` vs 原 Python 管线）

在 180 秒 44.1 kHz 立体声合成测试（`sigma=3, strength=75, align=true`，本机可通过 `purivox bench` 复现）中：

| 阶段 | Rust (`purivox bench`) | 原 Python (NumPy/SciPy) | 加速比 |
|---|---:|---:|---:|
| 核心对消 (`processing`) | **2.129 s** | 4.864 s | **2.28×** |
| 输出统计 (`analyzing_output`) | **0.002 s** | 0.009 s | **4.50×** |
| 端到端总耗时 (`TOTAL`) | **3.511 s** | 6.028 s | **1.72×**（较旧 Pyodide/WASM 方案 **>20×**） |

合成回归评测（`purivox eval`，`strength=100%, sigma=3`）：`phase_correlated_stereo` 对消深度 **22.18 dB**（与原基线完全持平），`room_25ms` **13.82 dB**（原 12.68 dB），`room_250ms` **7.96 dB**（原 6.30 dB），`unrelated_reference` 无关参考保留度 **0.999996**。合成指标仅用于算法回归验证，实际效果以现场录音听感为准。

## 安装指南

### 浏览器端

无需本地安装，可直接访问 [Purivox Web 版](https://purivox.wwchun.top/)，在本地浏览器中运行同一处理管线；详见[多平台与 CLI 说明](docs/web.md)。

### 桌面端安装包与独立 CLI

前往 [Release 发布页](https://github.com/ChouChiu/Purivox/releases/latest) 下载对应平台的预编译包（附带 `SHA256SUMS` 校验文件）：

- **Linux**：`.deb`、`.rpm` 或 `AppImage`
- **macOS**：Apple Silicon / Intel 应用包
- **Windows**：桌面安装包
- **独立 CLI**：各平台 `purivox` 原生命令行二进制文件

macOS 版本首次打开时若提示未签名，请在「访达」中右键点击 `Purivox.app` 并选择「打开」。

### 从源码运行

需要安装 **Rust**（Edition 2024 工具链）、**Bun** 与 **Native Shell CLI (`nsh` 0.9.0+)**；如需使用链接下载功能，系统中还需可用的 `yt-dlp`（可选 `ffmpeg`）。

```bash
# 安装前端校验依赖（Biome）
bun install --frozen-lockfile

# 启动 NSH 原生桌面应用
nsh run

# 构建并运行原生 Rust CLI
cargo run --release -p purivox-cli -- --help
```

## 图形界面使用

### 垫音消除工作室

1. 在**首页**或**垫音消除**左侧栏拖入/选择**舞台或现场录音**（`Mod+O`），再添加录音中播放过的**歌曲音源**（`Mod+Shift+O` 或「添加文件夹」）。
2. 只处理一首歌时可直接点击**开始处理**（`Mod+Enter`）；录音包含多首歌、拼接或间奏时，建议先点**识别歌曲**（`F5`）检查波形与时间线。
3. 在时间线中可点击波形块定位试听、取消勾选跳过片段、直接编辑起止时间或手动「添加片段」；未匹配区间保留现场原音。
4. 选择导出**现场人声**、**垫音**或**两者**，按需调整消除强度（默认 75%）或开启**多音源叠消**。
5. 完成后在底部**试听区**点击播放（`Mod+P`），使用**现场人声 / 垫音 / 原始现场**分段控件或 `Mod+Shift+A` 零延迟对比效果，并在下方遥测条查看采样率、位深、峰值与 RMS。

### 常用快捷键

| 操作 | 快捷键 |
|---|---|
| 打开舞台/现场录音 | `Mod+O`（macOS 为 `Cmd`，Linux/Windows 为 `Ctrl`） |
| 添加歌曲音源 | `Mod+Shift+O` |
| 从链接/搜索获取音频 | `Mod+D` |
| 识别歌曲 | `F5` |
| 开始处理（消除垫音） | `Mod+Enter` |
| 取消任务 / 关闭浮层 | `Esc` |
| 播放 / 暂停试听 | `Mod+P` |
| 切换 A/B/原音试听轨 | `Mod+Shift+A` |
| 折叠 / 展开侧边栏 | `Mod+\` |
| 切换首页 / 工作室 / 设置 | `Mod+1` / `Mod+2` / `Mod+3` |
| 打开设置 | `Mod+,` |

### 从链接获取参考音源

在录音选择栏与音源列表中点击**获取**（`Mod+D`）：

1. 直接粘贴 YouTube 或 YouTube Music 链接，或按平台搜索 YouTube 视频 / YouTube Music 歌曲。
2. 已下载的音频保存在「已下载」标签页，支持按标题、频道或文件名筛选；相同视频 ID 自动复用本地缓存。
3. 附带播放列表参数的链接仅提取当前单曲（`noplaylist`）。
4. 若链接需要登录态（会员曲目、年龄限制或人机验证），可在**设置 → 浏览器 Cookie**中选择浏览器（Linux 下同时支持指定密钥环后端）。

系统存在 `ffmpeg` 时默认提取为 WAV；未安装时保留原始容器，直接由内建 Symphonia 解码器读取。

## 命令行使用（`purivox`）

独立原生 CLI 位于 `crates/purivox-cli`，发布包可直接运行 `purivox`，源码环境可用 `cargo run --release -p purivox-cli --` 替代。

### 查看帮助、版本与自检

```bash
purivox --version
purivox --help
purivox mr --help
purivox --selftest
```

### 参考对消（`mr`）

```bash
# 标准单音源对消
purivox mr "现场录音.wav" "歌曲音源.wav" "现场人声.wav"

# 多音源、自定义强度与双轨导出
purivox mr "演唱会录像.m4a" "歌曲A.flac" "歌曲B.flac" "现场人声.wav" \
  --strength 75 --sigma 8 --align --tracks both --lang zh_cn
```

| 参数 | 可选值 | 说明 |
|---|---|---|
| `--strength` | `0`～`100` | 垫音消除强度，默认 `75` |
| `--sigma` | `1`、`3`、`8`、`16` | 统计平滑窗口秒数，默认 `1`（GUI 固定使用 `1`） |
| `--align` / `--no-align` | 开关 | 自动时延与漂移对齐，默认开启 |
| `--stack` / `--no-stack` | 开关 | 多音源叠消（逐层消除重叠片段），默认关闭 |
| `--tracks` | `vocal`、`backing`、`both` | 导出音轨，默认 `vocal` |
| `--lang` | `zh_cn`、`zh_tw`、`en_us`、`ja_jp`、`ko_kr` | 控制台进度语言 |

### 音源下载（`fetch`）

```bash
purivox fetch "https://www.youtube.com/watch?v=..."   # 直接下载
purivox fetch "关键词" --limit 5                      # 搜索 YouTube 视频
purivox fetch "歌名 歌手" --music                      # 搜索 YouTube Music 歌曲
purivox fetch "关键词" --pick 2                       # 下载指定序号项
purivox fetch --list                                  # 列出本地缓存
```

下载成功后在标准输出打印文件绝对路径，可直接串联给 `purivox mr`。

### 算法评测与基准（`eval` / `bench`）

```bash
purivox eval    # 合成场景对消深度与双引擎分派回归测试
purivox bench   # 分阶段耗时与峰值内存（RSS）基准
```

## 输入输出规范

- **格式支持**：内建 Rust Symphonia 解码器原生支持 WAV、FLAC、MP3、AAC/M4A、OGG/Vorbis、Opus、AIFF、WebM 等常见格式，无需依赖外部解码框架。
- **采样率与位深**：全程在现场录音原生采样率下处理；8/16-bit PCM 输出 16-bit WAV，24/32-bit PCM、浮点及有损格式输出 24-bit WAV。
- **文件安全**：禁止覆盖任何输入文件；写出采用同目录临时文件 + 原子替换，任务中止不留残缺产物。
- **协作式取消**：CLI 监听 `Ctrl+C`（退出码 `130`），界面通过 `JobHandle.cancel()` 及时终止后台任务。

## 技术文档

系统架构、DSP 算法原理与开发指南参见 [docs/](docs/README.md)：

- [架构与数据流](docs/architecture.md)
- [参考对消](docs/reference-removal.md)
- [音源匹配、时间线与分段渲染](docs/matching.md)
- [多平台架构与原生 CLI](docs/web.md)
- [开发与贡献](docs/CONTRIBUTING.md)
- [设计系统与交互规范（DESIGN.md）](DESIGN.md)

## 许可证与致谢

- [Vocal-Extractor](https://github.com/IamYei/Vocal-Extractor)：频域人声消除思路参考。
- [Ultimate Vocal Remover GUI](https://github.com/Anjok07/ultimatevocalremovergui)：无参考音源场景的深度学习分离基准工具。

本项目采用 [AGPL-3.0-or-later](LICENSE) 许可证开源发布。
