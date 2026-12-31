# Purivox 技术文档

<p align="left">
  <strong>简体中文</strong> · <a href="en/README.md">English</a>
</p>

本目录记录 Purivox 的系统架构设计、原生 Rust 数字信号处理（DSP）算法原理、多平台构建模型与工程开发规范。普通用户的安装与使用指南请参阅 [项目首页](../README.md)，UI 设计系统与动效规范请参阅 [DESIGN.md](../DESIGN.md)。

## 文档索引

| 文档 | 主要内容 |
|---|---|
| [架构与数据流](architecture.md) | NSH + Rust 分层边界、异步任务与 Rayon 并行模型、内存映射、同步 A/B 试听与响应式布局 |
| [参考对消](reference-removal.md) | 全局倍速与时间对齐、复数传递矩阵估计、残差能量掩码与双轨导出 |
| [音源匹配、时间线与分段渲染](matching.md) | 多音源对数谱通量特征、候选聚类定位、时间线交互模型与分段渲染管线 |
| [多平台架构与原生 CLI](web.md) | NSH 桌面端（Linux / macOS / Windows）、Web 目标部署与独立 Rust 命令行工具 `purivox` |
| [开发与贡献](CONTRIBUTING.md) | Rust + Bun + NSH 环境搭建、编码与多语言规范、测试门禁、CI/CD 与版本发布流程 |

## 阅读导引

- **系统实现与并发模型**：查阅[架构与数据流](architecture.md)，了解 NSH 前端、`ext/purivox-native` FFI 桥接、`crates/purivox-dsp` 核心引擎与 `crates/purivox-cli` 的调用边界。
- **算法细节与对消质量**：查阅[参考对消](reference-removal.md)，了解频域复数相减、自适应门限与混响能量回退模型。
- **多音源匹配机制**：查阅[音源匹配、时间线与分段渲染](matching.md)，了解指纹提取、Viterbi 分段匹配、时间线编辑与几何引擎选择规则。
- **多平台打包与命令行**：查阅[多平台架构与原生 CLI](web.md)，了解桌面端、Web 端与独立 CLI 如何共享同一套 Rust 引擎。
- **贡献代码与发布验证**：查阅[开发与贡献](CONTRIBUTING.md)，遵循架构边界门禁、Biome/Clippy 检查与提交规范。

> 文档描述以当前仓库代码实现为准。文中所引用的合成测试指标用于验证算法在确定性输入下的无损性与抗退化能力，实际处理质量以现场音频素材的真实听感为准。
