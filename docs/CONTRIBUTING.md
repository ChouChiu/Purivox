# 开发与贡献

<p align="left">
  <strong>简体中文</strong> · <a href="en/CONTRIBUTING.md">English</a>
</p>

本文档阐述 Purivox 项目的开发环境搭建、架构分层规则、Rust 与 TSX/NSH 编码规范、五语言国际化维护、本地验证门禁与发布流程。

## 开发环境搭建

项目基于 **Rust（Edition 2024）**、**Bun** 与 **Native Shell CLI (`nsh` 0.9.0+)** 构建。克隆仓库后，在根目录安装前端校验依赖：

```bash
bun install --frozen-lockfile
```

验证本地环境：

```bash
nsh run                                          # 启动 NSH 原生桌面应用
bun run verify                                   # Biome 检查 + 架构边界 + nsh check/build/test
cargo test --workspace --release                 # 运行纯 Rust DSP 引擎与 CLI 测试
cargo run --release -p purivox-cli -- --selftest # 运行端到端管线自检
```

如需开发或测试链接下载功能，请确保 `yt-dlp`（可选 `ffmpeg`）位于系统 `PATH` 中。

## 模块分层准则

系统依赖方向严格自顶向下：

```text
App.tsx ─▶ src/app/ ─▶ src/features/* ─▶ src/shared/ ─▶ ext/purivox-native ─▶ crates/purivox-dsp
                             │                │                                       ▲
                             └────▶ src/ui/ ◀─┘                                       │
                                      │                                       crates/purivox-cli
                                 nsh/base, nsh
```

- `src/ui/` 仅导入 `nsh`、`nsh/base` 与同层组件，严禁导入 `shared`、`features/*`、`app` 或 `App.tsx`；
- `src/shared/` 可导入 `src/ui/` 与 `purivox-native`，严禁导入 `features/*`、`app` 或 `App.tsx`；
- 各功能包（`src/features/*`）互不导入，且**严禁直接导入 `nsh/base` 控件**（所有交互控件由 `src/ui/` 封装）；
- `src/app/` 严禁导入 `App.tsx`；
- `crates/purivox-dsp` 严禁引入任何 `nsh-*` 依赖；`ext/purivox-native` 保持独立 `[workspace]` 并被根 `Cargo.toml` 排除，避免与 `.nsh/rust/` 构建冲突。

前端分层由 `scripts/check-architecture.mjs`（`bun run arch`）静态检查，违背规则将导致 CI 与 `bun run verify` 失败。

## 编码规范

### Rust（`crates/`、`ext/`）

- 使用 Rust Edition 2024；对用户输入、文件 I/O 与外部进程结果禁止使用 `unwrap()`/`expect()`，统一通过 `crates/purivox-dsp/src/error.rs` 返回结构化错误；
- 保持 `cargo fmt --check` 与 `cargo clippy --workspace --all-targets -- -D warnings` 零警告；
- `ext/purivox-native` 仅作薄 FFI 绑定，所有耗时计算与 I/O 必须在 `nsh_core::blocking(...)` 内执行，严禁阻塞 NSH 引擎线程；
- 所有跨边界 DTO 使用 `#[derive(JsObject)]` 或 `#[derive(PropEnum)]`（camelCase 字符串联合），确保 `.nsh/types/purivox-native.d.ts` 自动保持同步；
- 解码、重采样、匹配、拉伸、分块对消与写出循环中须定期检查 `CancellationToken`。

### TSX、UI 与设计系统（`src/`、[DESIGN.md](../DESIGN.md)）

- **语义令牌优先**：禁止硬编码 hex/RGBA 颜色、调色板类（如 `bg-zinc-*`）或任意点数字面量（如 `p-[13px]`），全部使用 `theme.json` 定义的语义类与 4 pt 间距刻度；
- **组件封装边界**：业务模块一律使用 `src/ui/` 组件，不得直接导入 `nsh/base`；
- **命令与快捷键**：窗口快捷键统一注册于 `src/shared/commands.ts`，由 `src/app/shortcuts.ts` 绑定并在 `src/app/AppMenu.ts` 同步；
- **无障碍与动效**：每个可交互控件须具备清晰的 `focus-visible:` 焦点环，纯图标按钮必须提供 `accessibilityLabel`，所有动画遵循 `DESIGN.md` 动效令牌并尊重 `reduceMotion()`；
- **格式与检查**：使用 Biome 推荐规则与制表符缩进（`bun run lint` / `bun run format`），例外规则须在行内注明原因。

### 音频处理与 DSP 演进准则

- 导出文件严格保持现场输入音频的原生采样率与格式位深（8/16-bit PCM 输出 16-bit WAV；24/32-bit PCM、浮点与有损输入输出 24-bit WAV），严禁无物理意义的升采样；
- 长音频按 `BLOCK_FRAMES`（262 144 帧）流式处理，桌面端使用 `memmap2` 映射并主动释放非活跃页，写出统一采用临时文件 + 原子替换；
- DSP 算法改动须以量化指标为依据：提交前运行 `purivox eval` 与 `purivox bench` 对比对消深度、引擎分派、耗时与峰值 RSS，并配合真实舞台素材试听核对。

## 多语言国际化（i18n）

五种语言（`zh_cn`、`zh_tw`、`en_us`、`ja_jp`、`ko_kr`）作为静态 TypeScript 词库内置于 `src/shared/i18n/`：

1. **键集合一致**：新增、修改或删除文案键时，必须同步更新全部五种语言文件；
2. **正体中文规范**：`zh_tw` 须符合台湾正体技术术语（如「檔案」、「取樣率」、「辨識」、「資料夾」、「位元深度」），禁止直接做简繁字形转换；
3. **术语统一**：严格遵循四项核心产品术语（`舞台/现场录音`、`歌曲音源`、`现场人声/消音结果`、`垫音`）；
4. **进度解耦**：Rust 核心仅发出未翻译的 `(key, values)` 进度事件，由前端与 CLI 各自按当前语言渲染。

## 本地验证流程

提交代码前请执行完整门禁：

```bash
# 前端 + NSH 完整验证（Biome + 架构边界 + nsh check + nsh build + nsh test）
bun run verify

# Rust 格式化、静态检查与发布态测试
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --release

# CLI 自检与算法/性能回归
cargo run --release -p purivox-cli -- --selftest
cargo run --release -p purivox-cli -- eval
cargo run --release -p purivox-cli -- bench
```

如需验证真实窗口渲染与截图（需桌面或浏览器环境）：

```bash
nsh test App.tsx --target linux
nsh test App.tsx --target web --browser /usr/bin/google-chrome-stable
```

修改文档后，请确认 `README.md` / `README_EN.md` 及 `docs/` / `docs/en/` 逐文件成对存在且无断链。

## Git 提交规范

- **Commit 标题**：`type(scope): description`（小写祈使句，无句号）。常见类型：`feat`、`fix`、`perf`、`refactor`、`docs`、`ci`、`build`、`chore`；常见范围：`dsp`、`ui`、`native`、`cli`、`audio`、`i18n`、`isolation`、`settings`、`shared`、`release`；
- **Commit 正文**：使用英文说明改动背景、关键约束与设计取舍，按 80 字符列宽折行；
- **更新日志**：面向用户的实质性改动须同步更新 `CHANGELOG.md`（中英双语对照）。

## 发布流程（维护者参考）

1. 同步更新 `nsh.json`、`package.json` 及 `crates/`、`ext/` 中的版本号；
2. 在 `CHANGELOG.md` 顶部新增对应版本小节：`## v<版本> — <日期>`；
3. 提交变更并推送带注释标签：

```bash
git tag -a v2.0.0 -m "Purivox v2.0.0"
git push origin main --follow-tags
```

GitHub Actions `release.yml` 将自动执行完整质量门禁、通过 `nsh package` 构建多平台桌面与 Web 产物、编译各平台 `purivox` 独立 CLI 并发布 `SHA256SUMS` 校验文件。
