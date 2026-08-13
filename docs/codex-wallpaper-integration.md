# Codex Wallpaper 集成与上游合并方案

## 目标

在 Windows 上把用户已安装的 Wallpaper Engine 动态壁纸显示在 Codex 桌面窗口后方，并由 Codex++ 管理启动、停止、状态和窗口恢复。

本功能不替代现有 DreamSkin 和图片覆盖层：

- DreamSkin：负责 Codex 主题、配色和静态背景。
- 图片覆盖层：负责简单的静态图片显示。
- Codex Wallpaper：只负责 Wallpaper Engine 动态壁纸。

## 个人分支第一版

分支：`codex/codex-wallpaper`

第一版采用最小 Windows 原生实现：

1. 管理器选择 Wallpaper Engine 壁纸目录中的 `project.json`。
2. 自动探测或手动指定 `wallpaper64.exe`。
3. 调用 Wallpaper Engine 的 `openWallpaper` 和 `playInWindow` 创建独立壁纸窗口。
4. 选择当前最大的可见 `codex.exe` / `chatgpt.exe` 顶层窗口。
5. 只给该 Codex 窗口增加透明样式，并把壁纸窗口保持在它后方。
6. 同步移动、缩放、最小化和恢复。
7. 停止、管理器退出或目标窗口消失时，仅恢复本次修改的 Codex 窗口，并仅关闭本次创建的壁纸窗口。

每次启动使用唯一 Wallpaper Engine 窗口名，避免多个 Codex++ 实例互相关闭对方的壁纸窗口。

### 第一版边界

- 仅支持 Windows。
- 管理器进程必须保持运行；退出管理器会安全停止动态壁纸。
- 使用整个 Codex 顶层窗口的不透明度实现视觉混合，因此文字和控件也会随之变淡。
- 与 DreamSkin、图片覆盖层互斥，启动时不会自动修改用户原有外观设置。
- 不包含壁纸搜索、Steam Workshop 下载、音量控制和 Wallpaper Engine 属性面板。

## 推荐的上游架构

个人分支可以先验证核心体验；提交给 BigPizzaV3/CodexPlusPlus 前，建议把运行时所有权从管理器移动到现有 launcher：

```text
Codex++ Manager
  └─ 保存设置 / 发出启动停止命令
        ↓
Codex++ launcher 与本机 helper
  ├─ 启动并监控 Codex
  ├─ 持有 WallpaperRuntime
  ├─ 记录目标 HWND、原始样式和唯一壁纸 HWND
  └─ Codex 退出前先恢复窗口
        ↓
用户本机 Wallpaper Engine
  └─ project.json → 独立 playInWindow 窗口
```

这样即使管理器隐藏或退出，动态壁纸仍能跟随 Codex 生命周期；管理器只是控制面板，不再持有窗口恢复状态。

## 建议拆分的上游 PR

### PR 1：Windows 动态壁纸核心与设置

- 新增 Windows-only `codex_wallpaper` 模块。
- 新增壁纸路径、Wallpaper Engine 路径、不透明度和亮度设置。
- 增加唯一会话窗口名、目标 HWND 所有权和精确恢复。
- 增加 DreamSkin / 图片覆盖层互斥校验。
- 不加入旧 WPF UI、安装器、现成 EXE、图标或壁纸资源。

### PR 2：launcher 生命周期托管

- Codex 启动并获得目标窗口后启动壁纸。
- Codex 移动、缩放、最小化和重建窗口时重新同步或安全重连。
- Codex 正常退出、崩溃或 Codex++ 退出时先执行精确恢复。
- 通过现有本机 helper 暴露 `start / stop / status`，管理器只调用这些接口。

### PR 3：可选的透明内容层

在上游愿意接受更深的界面集成后，复用现有 CDP/DreamSkin 注入通道，只让 Codex 内容背景透明，而不是降低整个顶层窗口的不透明度。该阶段必须：

- 保留文字、按钮和输入框的完全不透明度。
- 不复制旧项目中硬编码 `9222/9229` 的 CDP 客户端。
- 跟随 Codex++ 已有的动态调试端口和注入生命周期。
- 在 Codex DOM 变化时安全降级回第一版或停止，而不是留下不可操作界面。

## 安全与许可证边界

- Codex++ 只调用用户本机已有的 Wallpaper Engine，不分发 Wallpaper Engine 或 Steam Workshop 内容。
- 本实现是独立 Rust 重写，不复制 `we-codex-bg` 中未明确许可的 C++/C#、图标和二进制。
- 只保存并恢复确实由当前会话修改的 HWND 样式；禁止遍历并修改 Codex 的所有子窗口。
- 第三方壁纸的授权由用户自行确认，Codex++ 不打包壁纸文件。

## 合并前测试矩阵

### 自动测试

- 设置默认值、持久化、路径去空格和数值范围。
- `project.json` 文件名和存在性校验。
- 每次启动生成不同的 Wallpaper Engine 窗口名。
- Windows 之外的平台返回 `unsupported`，不影响现有构建。
- Tauri 命令注册完整，外观冲突时拒绝启动。

### Windows 实机测试

- 启动、重复应用、停止。
- 移动、缩放、最大化、最小化、恢复和多显示器 DPI。
- Codex 退出、Wallpaper Engine 窗口退出、管理器退出和异常崩溃恢复。
- 两个 Codex++ 实例互不干扰。
- DreamSkin / 图片覆盖层冲突提示正确。
- 运行前后 Codex 原始窗口样式完全一致，鼠标、输入框和菜单仍可操作。

## 上游评审重点

1. 是否接受 Windows-only、Wallpaper Engine 可选依赖。
2. 是否要求第一份 PR 就把运行时移动到 launcher。
3. UI 应作为“皮肤管理”的子页，还是独立 `Codex Wallpaper` 页面。
4. 是否接受第一版顶层窗口不透明度，或要求与透明内容层同时交付。
5. Wallpaper Engine CLI 行为是否需要维护者提供额外的真实环境验证。
