# Daliwan Postman

轻量级桌面 HTTP / WebSocket 调试工具，基于 **Tauri 2 + Rust** 构建，体积小、启动快、无浏览器依赖。

![主界面](docs/screenshot-main.png)

![Tauri](https://img.shields.io/badge/Tauri-2.0-blue) ![Rust](https://img.shields.io/badge/Rust-1.77+-orange) ![License](https://img.shields.io/badge/License-MIT-green)

## 功能特性

### HTTP 请求
- 7 种请求方法（GET / POST / PUT / DELETE / PATCH / HEAD / OPTIONS）
- Query Params / Headers 键值编辑，支持 **Bulk Edit** 批量模式（每行 `key:value`，`#` 注释行）
- Body 四种类型：none / form-data / x-www-form-urlencoded / raw（JSON / Text / XML / HTML / JS）
- raw JSON 实时语法高亮 + 一键格式化
- 响应区：状态码着色、耗时/大小统计、JSON 自动格式化高亮、响应头表格

### 二进制响应
- 按 Content-Type 自动分流：图片直接预览，其他二进制文件提供下载按钮
- 文件名优先取自 Content-Disposition，其次从 URL 推断

### WebSocket
- ws:// 与 wss:// 连接（自定义 Header 支持）
- 消息日志：收发双方按方向着色，JSON 消息自动格式化高亮，Ctrl+Enter 发送

### 项目管理
- 多项目 → 文件夹 → 请求 三级组织结构
- 多 Tab 编辑：并行打开多个请求、未保存修改橙点标记、tab 栏常驻 ＋ 新建按钮
- 按项目导出 zip / 从 zip 导入，导出支持系统"另存为"对话框选择位置
- 文件夹批量运行（Collection Runner）：一键跑完文件夹内全部 HTTP 请求，汇总通过/失败结果与耗时

### 其他
- 启动默认开一个草稿请求 tab（Postman 习惯）
- Ctrl+S 保存当前请求
- 亮 / 暗双主题
- 数据持久化到本地 `workspace.json`，重启不丢

## 界面预览

浅色主题（默认）为 Postman 风格配色，支持一键切换暗色。

- 左侧：项目 → 文件夹 → 请求 树形集合，方法色标签（GET 绿 / POST 橙 / WS 紫）
- 右侧：多 Tab 编辑，Bulk Edit 批量参数，响应 JSON 自动高亮

## 开发环境要求

### 基础工具链

- **Rust 1.77+（stable）**：Tauri 2 的最低要求，推荐使用最新 stable
- **Cargo**：随 Rust 一并安装，依赖版本已锁定在 `Cargo.lock`，直接 `cargo build` 即可复现构建
- **Node.js（可选）**：仅用于 Tauri 构建脚本；前端为纯静态 HTML，**无 npm 构建、无 `package.json`**，不装 Node.js 不影响编译

### 平台依赖

Tauri 2 在运行时依赖各平台的系统 WebView 组件，开发前请确认对应环境已就绪：

- **Windows**：MSVC 或 GNU 工具链均可。GNU 工具链（`x86_64-pc-windows-gnu`）需要 binutils 提供的 `dlltool` / `as` / `windres`；运行时依赖 **WebView2** 运行时（Windows 10/11 通常已预装，无需额外安装）
- **macOS**：依赖系统自带的 WebKit（无需额外安装）；打包需 Xcode 命令行工具（`xcode-select --install`）
- **Linux**：需安装 WebKitGTK 开发包（如 `libwebkit2gtk-4.1-dev`、`libgtk-3-dev`、`librsvg2-dev`、`libayatana-appindicator3-dev` 等，具体以 Tauri 官方 Linux 前置依赖清单为准）

### 构建产物

- 开发模式：`cargo run`，前端热更新无需重新编译
- 生产构建：`cargo build --release`，产物位于 `target/release/daliwan-postman.exe`（Windows）

## 快速开始

```bash
# 开发模式运行
cargo run

# 生产构建（产物在 target/release/daliwan-postman.exe）
cargo build --release
```

无需 `npm install`——前端就是 `ui/index.html` 一个文件，由 Tauri 在编译期嵌入二进制。

## 项目结构

```
daliwan-postman/
├── src/main.rs         # Rust 后端：HTTP 发送（reqwest）、WebSocket（tokio-tungstenite）、
│                       # 项目 zip 导入导出、批量运行、文件持久化
├── ui/index.html       # 前端单文件（原生 HTML/CSS/JS，无框架）
├── icons/icon.ico      # 应用图标
├── capabilities/       # Tauri 权限配置（dialog 插件）
└── tauri.conf.json     # Tauri 配置（窗口、打包、前端嵌入）
```

## 技术栈

| 层 | 技术 |
|---|---|
| 框架 | Tauri 2 |
| 后端 | Rust + reqwest + tokio-tungstenite |
| 前端 | 原生 HTML / CSS / JS（零依赖） |
| 持久化 | 本地 JSON 文件 |

## 设计说明

- **无框架前端**：单文件 HTML，直接调用 `window.__TAURI__` API，无构建链路，改完重编译即生效
- **零依赖前端 UI**：所有图标为内联 SVG symbol，所有下拉为自绘组件，不引任何第三方 UI 库
- **导出格式**：zip 内为 `project.json`（含项目名与接口树），任何工具可解析

## License

MIT
