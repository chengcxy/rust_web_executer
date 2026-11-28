# RustScope (`rust_web_executer`)

一个零外部依赖的 **Web 版 Rust 代码运行与交互式调试器**，后端完全使用 Rust 标准库实现 HTTP/1.1 + SSE 服务，通过 `rustc` 与 `rust-gdb` (GDB/MI3) + Linux PTY 提供完整的源码级调试能力。

## 核心功能

- **零第三方依赖编译**：后端纯 Rust (`std` only)，前端纯 HTML/CSS/JS，离线环境开箱即用。
- **在线编译与精准诊断**：调用 `rustc --error-format=json`，自动在编辑器行号与「编译诊断」面板标注错误/警告位置与完整提示。
- **完整交互式 GDB 调试**：
  - 源码行号点击设置/取消断点，右键或 Shift+点击设置**条件断点**（支持调试暂停期间动态增删改断点）。
  - 支持 **继续 (`F5`)、暂停 (`SIGINT`)、单步跳过 (`F10`)、单步进入 (`F11`)、单步跳出 (`Shift+F11`)、重启与停止 (`Shift+F5`)**。
  - 默认跳过 Rust 标准库 (`std`/`alloc`/`core`)，单步进入直接落入用户函数（可一键关闭）。
  - 自动集成 `rust-gdb` Pretty Printers，优雅展示 `String`、`Vec<T>`、`HashMap`、结构体与枚举，并支持**变量树懒加载展开**与**单步变更高亮**。
  - **调用栈切换**：点击任意栈帧查看对应上下文的局部变量与源码位置。
  - **监视表达式 & 调试控制台**：随时对 Rust 表达式求值，或输入 `/gdb <命令>` 执行原生 GDB 命令。
- **独立 PTY 终端**：程序标准输出与 GDB 协议完全隔离，实时流式输出并支持交互式 `stdin` 输入。
- **内置 6 个 Rust 调试示例**：覆盖结构体与 `Vec`、递归调用栈、冒泡排序、所有权与 `HashMap`、交互式 `stdin` 以及二分查找排错练习。

## 环境要求

- Linux（使用 POSIX PTY 与信号机制）
- `rustc` / `cargo`
- `rust-gdb`（或 `gdb`）

## 快速启动

```bash
cargo run -- --port 8080
```

启动后访问 `http://localhost:8080` 即可使用。

运行单元测试：

```bash
cargo test
```
