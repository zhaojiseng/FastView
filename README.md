# FastView

极低内存占用的原生 Windows 多屏实时布局预览工具（纯 Rust + DXGI Desktop Duplication + DirectComposition）。

*Ultra-low-memory native Windows multi-monitor real-time layout preview tool written in Rust.*

---

## 特性亮点

- **全屏同步布局预览**：按下全局快捷键（默认 `Win+G`），自动在当前连接的所有显示器上弹出透明置顶预览窗，按真实物理排列比例（含负坐标、不同分辨率、混排 DPI 与旋转方向）实时展示所有屏幕。
- **防无限递归（防套娃）**：预览窗口启用 `WDA_EXCLUDEFROMCAPTURE`，DWM 在合成采集帧时自动剔除预览窗本身，始终呈现被遮挡后的真实桌面。
- **极低常驻内存（双进程单二进制）**：
  - **常驻 Daemon**：不加载 `d3d11.dll` / `dxgi.dll` / `dcomp.dll` 及显卡驱动堆，阻塞式 `GetMessageW` 事件循环实现 `0%` 空闲 CPU。
  - **按需 Ephemeral Worker**：按下快捷键时拉起渲染子进程；隐藏后立即释放显存资源，温待机 `worker_idle_ttl_secs`（默认 15s）到期后自动退出，由操作系统 100% 回收显卡驱动堆内存。
- **一次采集、多屏共享**：连接 $N$ 块屏仅创建 $N$ 路采集（而非 $N \times N$）；同显卡走 `IDXGIOutput5::DuplicateOutput1` GPU 零拷贝 `CopyResource`，跨显卡走 staging 桥接，不支持 DXGI 的虚拟显示器自动按单屏回退 GDI `BitBlt`。
- **双层自定义 & 可视化编辑**：
  - **目标窗口定位**：按显示器单独设置位置、大小、对齐锚点（9 种预设 + `Custom`）、边距、透明度与鼠标穿透。
  - **源显示区域（ROI）**：支持全局虚拟桌面视口裁剪、单屏 ROI 局部裁剪、隐藏任务栏与屏蔽指定屏幕，配置按多屏拓扑指纹自动切换。
- **HDR 适配**：识别 `R16G16B16A16_FLOAT` 宽色域 HDR 输出并在 HLSL Shader 中进行平滑色调映射，防止预览过曝泛白。
- **开机自启与便携模式**：托盘右键一键切换 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`（无需管理员权限，且启动时自动修正移动后的 exe 路径）。

---

## 实测性能指标

实测环境：Windows 11，3 屏混排（双 4K `3840×2160` DPI 144 HDR + 1080p `1920×1080` DPI 96 HDR）。

| 指标 | 实测结果 |
| :--- | :--- |
| **常驻 Daemon 内存** | `0.06 ~ 0.08 MB` Working Set / `1.6 MB` Private Memory |
| **Daemon 已加载 GPU DLL** | `0` 个（无 `d3d11` / `dxgi` / `dcomp` / 显卡驱动） |
| **Release 单文件体积** | `0.665 MB`（`696,832` 字节，`opt-level="z"`, `lto=true`, `strip=true`） |
| **三屏零拷贝采集渲染帧耗时** | 首帧 `10.5 ms`，后续帧 **`0.5 ~ 1.4 ms`**（3/3 均为 `DXGI(SameAdapter-ZeroCopy)`） |

---

## 架构与模块

完整设计说明见 [docs/architecture.md](docs/architecture.md)。

| Crate | 职责 |
| :--- | :--- |
| `crates/fastview-core` | 纯 Rust（零 OS 依赖）：领域模型、拓扑指纹、多屏布局与 ROI UV 计算、配置读写、快捷键解析、IPC 协议 |
| `crates/fastview-platform` | Win32 非图形封装：显示器枚举（`EnumDisplayMonitors` + `QueryDisplayConfig`）、DPI v2、热键、开机自启、单实例锁、原生托盘、双向命名管道 IPC |
| `crates/fastview-capture` | 多 GPU 采集池：`DXGI` 同卡零拷贝、跨卡 staging 桥接、单屏 GDI `BitBlt` 自动回退 |
| `crates/fastview-render` | `DirectComposition` 预乘透明双缓冲窗口、HLSL SDF 圆角与 HDR 色调映射 Shader、轻量 GDI 缓存徽标、可视化编辑模式 |
| `crates/fastview-app` | 单二进制入口（默认 Daemon、`--minimized`、`--worker --pipe <name>`、`--self-test`）及清单嵌入 |

---

## 环境要求与构建

- **运行环境**：Windows 10 2004（Build 19041）及以上 / Windows 11
- **构建环境**：Rust stable（`x86_64-pc-windows-msvc`）

```powershell
# 运行单元测试
cargo test --workspace

# 构建最小体积 Release 单文件（输出至 target\release\fastview.exe）
cargo build --release

# 运行真机多屏采集与渲染自检
cargo run --bin fastview -- --self-test
```

---

## 使用与快捷键

- 直接运行 `fastview.exe`（或 `fastview.exe --minimized`）即可常驻系统托盘。
- 配置文件路径：默认 `%APPDATA%\FastView\config.toml`；若 `fastview.exe` 同目录存在 `config.toml`，则优先以便携模式加载。

### 默认按键

| 按键 | 功能 |
| :--- | :--- |
| `Win+G` | 显示 / 隐藏多屏实时预览（可在配置中改为 `mode = "hold"` 按住预览） |
| `F2` | 进入可视化编辑模式 |
| `F3` | 切换常驻置顶（Pin） |
| `Esc` | 隐藏预览（编辑模式下取消修改） |
| 左键点击缩略块 | 将光标瞬移至对应屏幕的物理坐标（非 Pin 模式下自动隐藏预览） |
| 右键窗口 | 打开快捷菜单（编辑 / 置顶 / 重置当前布局 / 隐藏） |

### 可视化编辑模式（按 `F2` 进入）

- **拖拽窗口内部**：移动当前屏幕预览窗口（自动钳制在屏幕边界内）
- **拖拽边框/四角**：实时缩放窗口尺寸
- **`Shift` + 左键拖框**：自定义该屏幕的源显示区域裁剪（ROI）
- **双击缩略块 / 按 `R`**：重置该屏幕 ROI 为全屏
- **鼠标滚轮**：调整窗口透明度（`0.25 ~ 1.0`）
- **按 `S`**：将当前窗口的归一化位置与大小同步到全部屏幕
- **按 `Enter`**：保存并按当前多屏拓扑指纹持久化至 `config.toml`

> **提示**：在 Windows 10/11 上，若启用了 **Xbox Game Bar**，`Win+G` 可能会被系统抢占；可在「Windows 设置 → 游戏 → Game Bar」中关闭，或在 `config.toml` 中自定义其他快捷键（修改后托盘右键「重新加载配置」即可生效）。

### 配置文件示例

```toml
version = 1

[general]
autostart = false
memory_mode = "ephemeral_worker" # "ephemeral_worker" | "resident_trim"
worker_idle_ttl_secs = 15
max_fps = 30
click_to_teleport = true

[hotkey]
trigger = "Win+G"                # 支持 Ctrl/Alt/Shift/Win + A-Z/0-9/F1-F24/Space 等
mode = "toggle"                  # "toggle" | "hold"
edit_mode_key = "F2"
pin_toggle_key = "F3"

[default_window]
enabled = true
anchor = "Center"
margin_px = 24
opacity = 0.95
click_through = false

[default_window.rect]
type = "Normalized"
x = 0.25
y = 0.25
width = 0.5
height = 0.5

[default_source]
virtual_desktop_viewport = { x = 0.0, y = 0.0, width = 1.0, height = 1.0 }
excluded_monitors = []
exclude_self_monitor = false
exclude_taskbar = false

[style]
padding_px = 12.0
tile_gap_px = 8.0
corner_radius_px = 10.0
highlight_self_border = true
show_cursor_indicator = true
show_monitor_badge = true
```

---

## 开源协议

本项目基于 [MIT License](LICENSE) 开源。
