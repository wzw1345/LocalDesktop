# LocalDesktop

LocalDesktop 是一个基于 Rust（系统编程语言）的局域网桌面监控、截屏、屏幕共享与远程控制工具，支持 Linux 和 Windows。程序启动后仅提供网页服务，所有采集与共享功能默认关闭，在网页中按需开启，空闲时保持极低资源占用。

## 功能概览

- **系统监控**：查看 CPU（中央处理器）、内存、网络接口与实时速率。
- **进程监控**：查看 CPU 与内存占用最高的进程；Linux 下额外统计进程的 socket（套接字）连接数。进程 CPU 百分比按“占系统总 CPU 的百分比”计算，与 Windows 任务管理器口径一致。
- **屏幕截图**：点击“立即截屏”按钮直接截取主屏幕，再次点击会自动覆盖上一次截图，无需额外开关。
- **屏幕共享与远程控制**：
  - 开启“屏幕共享”后自动包含远程鼠标和远程键盘，无需分别开启。
  - 支持查看实时画面、鼠标移动、左键/右键/双击/滚轮、远程文字输入和快捷按键。
  - 手机/平板支持轻点单击、上下滑动滚动、长按按住远端左键并拖动选择文字、拖动/选择模式、仅移动模式。
  - 远程键盘提供 `复制 Ctrl+C`、`粘贴 Ctrl+V`、`全选 Ctrl+A` 按钮，在远端屏幕内部完成复制粘贴。
  - 画面区域屏蔽手机/平板本机的长按选中和复制菜单，避免误复制本地内容。
- **实时视频编码**：
  - 使用 VP9（WebM 视频编码）实时传输，优先硬件编码，其次软件编码。
  - 硬件编码支持：NVIDIA `vp9_nvenc`、Intel `vp9_qsv`、Linux 下 AMD/Intel `vp9_vaapi`。
  - 软件编码兜底：`libvpx-vp9`。
  - 浏览器不支持 VP9 或视频解码失败时，自动回退到最初的 JPEG（联合图像专家组图像格式）5 FPS（每秒帧数）推流模式，并在共享区域显示提示。
- **默认低功耗**：未开启功能时不轮询系统/进程数据、不截屏；屏幕共享仅在开启且至少有一个网页连接时采集画面。
- **Windows 自动提权**：Windows 下启动时尝试通过 UAC（用户账户控制）以管理员权限运行，以便控制任务管理器等较高权限窗口；取消 UAC 后仍会以普通权限继续运行。
- **开源许可展示**：网页底部展示项目许可、直接依赖和完整第三方组件列表，并提供 `/license` 与 `/licenses` 访问地址。

## 支持平台与环境要求

### 支持平台

- Linux（X11 桌面环境；优先使用 X11 MIT-SHM（共享内存扩展）截屏，失败时回退 `screenshots` 库）
- Windows 10/11

### 编译环境

- Rust 2024 edition（Rust 工具链，包含 `cargo`）
- Linux：X11 相关开发环境（项目通过 `x11-dl` 动态加载 X11 库）
- Windows 交叉编译：`x86_64-pc-windows-gnu` 目标与 MinGW-w64 工具链
- 可选：FFmpeg（用于 VP9 视频编码；未安装时自动使用 JPEG 模式）

安装 Windows 交叉编译目标：

```bash
rustup target add x86_64-pc-windows-gnu
```

### FFmpeg（视频编码运行时）

VP9 实时视频共享通过外部 `ffmpeg` 进程完成，不随本项目打包。程序按以下顺序查找：

1. 环境变量 `LOCALDESKTOP_FFMPEG` 指定的路径
2. 程序同目录下的 `ffmpeg` / `ffmpeg.exe`
3. 系统 `PATH` 中的 `ffmpeg`

编码器探测顺序：

- Windows：`vp9_nvenc`（NVIDIA）→ `vp9_qsv`（Intel）→ `libvpx-vp9`（软件）
- Linux：`vp9_nvenc`（NVIDIA）→ `vp9_qsv`（Intel）→ `vp9_vaapi`（AMD/Intel，自动扫描 `/dev/dri/renderD*`）→ `libvpx-vp9`（软件）

每个编码器都会用实际输出分辨率进行探测，只有初始化成功才会使用。未找到 FFmpeg 或全部编码器不可用时，屏幕共享自动使用 JPEG 5 FPS 模式。

## 编译方式（Makefile）

项目根目录提供 [Makefile](Makefile)，常用命令如下：

| 命令 | 说明 |
|---|---|
| `make check` | 执行 `cargo check` 检查代码 |
| `make build` | 编译 debug（调试）版本 |
| `make release` | 编译 Linux release（发布）版本 |
| `make release-windows` | 编译 Windows release 版本（目标 `x86_64-pc-windows-gnu`） |
| `make run` | 运行 debug 版本 |
| `make run-release` | 运行 release 版本 |
| `make test` | 运行测试 |
| `make clean` | 清理构建产物 |
| `make help` | 显示 Makefile 帮助 |

可通过变量覆盖默认值：

```bash
make release RUST_PROJECT_DIR=/path/to/LocalDesktop BINARY_NAME=LocalDesktop
```

构建产物位置：

- Linux：`target/release/LocalDesktop`
- Windows：`target/x86_64-pc-windows-gnu/release/LocalDesktop.exe`

如果 crates.io 访问较慢，可在命令中临时指定镜像源，例如：

```bash
cargo --config 'source.tuna-sparse.registry="sparse+https://rsproxy.cn/index/"' build --release
```

## 使用方式

### 启动程序

```bash
./target/release/LocalDesktop
./target/release/LocalDesktop --port 18080
./target/release/LocalDesktop -p 18081
LOCALDESKTOP_PORT=18082 ./target/release/LocalDesktop
```

参数说明：

- `-p, --port <端口>`：监听端口，默认 `18080`；禁止使用 `8080`。
- `-h, --help`：显示帮助。
- `--no-elevate`：内部参数，用于 Windows 提权重试时避免循环，一般无需手动传入。
- 环境变量 `LOCALDESKTOP_PORT`：指定监听端口，命令行参数优先级更高。

启动后终端会打印局域网访问地址，例如：

```text
局域网访问: http://192.168.1.100:18080
本机访问: http://127.0.0.1:18080
```

在浏览器打开对应地址即可使用。局域网其他设备访问时，请确保系统防火墙允许该端口。

### 网页功能使用

1. **系统监控**：打开“系统监控”开关后开始采集 CPU、内存和网络数据；关闭后停止轮询。
2. **进程监控**：打开“进程监控”开关后显示 CPU 与内存占用最高的进程；Linux 下额外显示连接数。
3. **屏幕截图**：点击“立即截屏”按钮截取主屏幕，每次点击自动覆盖上一张截图。
4. **屏幕共享**：
   - 打开“屏幕共享”开关，自动启用远程鼠标、远程键盘和画面显示。
   - 画面显示优先级：VP9 视频流（硬件编码优先）→ 不可用时自动回退 JPEG 5 FPS 模式。
   - 浏览器不支持 VP9 或解码失败时，画面下方会显示提示：`当前浏览器不支持 VP9 视频解码，已自动切换为 JPEG 画面模式`。
   - 手机/平板操作：
     - 轻点画面：远端左键单击
     - 上下滑动：远端滚轮滚动
     - 长按画面：按住远端左键，保持按住并拖动可选择文字或拖动窗口；松手后点“复制 Ctrl+C”
     - “拖动/选择”：按下左键拖动；适合精确选中文字
     - “仅移动”：只移动鼠标不点击
     - “右键”“双击”“滚轮上/下”：对应远端鼠标操作
     - 远程键盘：先点远端输入框获得焦点，再在页面输入框中输入并发送；支持快捷按键和 `复制 Ctrl+C`、`粘贴 Ctrl+V`、`全选 Ctrl+A`
5. **开源许可**：页面底部可查看直接依赖、全部第三方组件和许可文本，也可访问 `/license`、`/licenses`。

### HTTP / WebSocket 接口

- `GET /`：网页界面
- `GET /license`：项目 Apache License 2.0 文本
- `GET /licenses`：第三方组件许可清单与许可证全文
- `GET /api/status`：当前状态与功能开关
- `POST /api/features/{feature}`：开启/关闭功能，`feature` 支持 `system`、`processes`、`share`
- `GET /api/system`：系统监控数据
- `GET /api/processes`：进程监控数据
- `GET /api/screenshot`：立即截取主屏幕并返回 JPEG
- `GET /ws/screen`：屏幕共享与远程控制 WebSocket（WebSocket 长连接协议）

WebSocket 协议简述：

- 服务端文本消息：`info`、`video-init`、`video-fallback`、`error`
- 服务端二进制消息（首字节为类型标记）：
  - `0x00`：JPEG 回退帧
  - `0x01`：视频初始化段（WebM 头部）
  - `0x02`：视频媒体分片（WebM Cluster 数据）
- 客户端文本消息：鼠标/键盘/文字/快捷键控制、`video-unsupported` 等

## 基本架构

```text
┌────────────────────────── 浏览器（static/index.html） ──────────────────────────┐
│  单页界面：功能开关、系统/进程面板、截图按钮、屏幕显示、触摸/鼠标/键盘控制、许可页脚  │
└───────────────────────────────┬───────────────────────────────────────────────┘
                                │ HTTP / WebSocket
┌───────────────────────────────▼───────────────────────────────────────────────┐
│                          web.rs（axum 路由与 WebSocket）                       │
│  状态接口 / 功能开关 / 系统与进程接口 / 截图接口 / 屏幕与控制 WebSocket 推送     │
└───────┬───────────────────────┬───────────────────────┬───────────────────────┘
        │                       │                       │
┌───────▼────────┐      ┌───────▼────────┐      ┌───────▼────────┐
│   state.rs     │      │   monitor.rs   │      │   screen.rs    │
│ 共享 AppState  │◄─────┤ 系统/进程监控  │      │ 截屏与推流循环 │
│ 开关/数据/广播 │      │ 按需采集线程   │      │ X11/回退截屏   │
└───────┬────────┘      └────────────────┘      └───────┬────────┘
        │                                               │
┌───────▼────────┐      ┌────────────────┐      ┌───────▼────────┐
│   input.rs     │      │   elevate.rs   │      │   video.rs     │
│ enigo 输入线程 │      │ Windows 提权   │      │ FFmpeg VP9 编码│
│ 鼠标/键盘/文字 │      │ UAC 检测与重启 │      │ 硬件优先/软兜底│
└────────────────┘      └────────────────┘      └────────────────┘
```

### 模块说明

| 文件 | 职责 |
|---|---|
| `src/main.rs` | 程序入口、参数解析、状态初始化、路由注册、端口绑定（含提权重启后的端口重试） |
| `src/state.rs` | 共享状态 `AppState`、功能开关、监控快照、输入命令、视频初始化信息与 WebSocket 广播事件定义 |
| `src/monitor.rs` | 按需采集系统整体 CPU/内存/网络，以及高占用进程；进程 CPU 除以逻辑核心数归一化到系统总 CPU 百分比 |
| `src/screen.rs` | 屏幕捕获（Linux 优先 X11 MIT-SHM，失败回退 `screenshots`）、JPEG 编码、共享推流循环与 JPEG 回退 |
| `src/video.rs` | 查找并探测 FFmpeg，按 VP9 硬件优先/软件兜底选择编码器，推送 WebM 分片流 |
| `src/input.rs` | 独立输入线程，按需初始化 `enigo`，处理鼠标、滚轮、文字、按键和 Ctrl 组合快捷键 |
| `src/elevate.rs` | Windows 下检测并请求管理员权限（UAC），支持 `--no-elevate` 防止循环 |
| `src/web.rs` | HTTP 接口、静态页面内嵌、WebSocket 连接与消息处理、视频能力协商和回退控制 |
| `static/index.html` | 单页前端界面、Canvas JPEG 显示、MSE（媒体源扩展）VP9 播放、触摸手势与远程控制逻辑 |
| `LICENSE` / `NOTICE` / `THIRD_PARTY_LICENSES.txt` | 项目许可、声明和第三方组件许可清单 |

### 数据流与线程

- **监控线程**：`monitor.rs` 后台线程按需刷新系统与进程数据；关闭开关时释放采集器，不进行采样。
- **推流任务**：`screen.rs` 的异步循环在“屏幕共享开启且至少一个网页连接”时工作；优先通过 `video.rs` 启动 FFmpeg VP9 编码，失败或浏览器不支持时切到 JPEG 5 FPS。
- **输入线程**：`input.rs` 独立线程接收 `InputCommand`，通过 `enigo` 向远端系统注入鼠标和键盘事件；仅在屏幕共享开启时接收控制消息。
- **WebSocket 广播**：屏幕事件通过 `tokio::sync::broadcast` 分发；视频初始化信息缓存于 `AppState`，新连接可立即获取当前视频头。
- **视频能力协商**：前端检测 MSE VP9 支持情况并通过 WebSocket 查询参数告知服务端；不支持时服务端直接走 JPEG，并在播放失败或超时后自动回退并提示。

## 注意事项与故障排查

- **没有画面/提示切换 JPEG**：说明当前浏览器不支持 VP9 MSE 解码或视频初始化失败，程序会自动回退 JPEG；请使用较新的 Chrome、Edge、Firefox 或 Safari。
- **一直使用 JPEG**：检查是否安装 FFmpeg，或是否缺少 `libvpx-vp9`/硬件编码器支持；可将 FFmpeg 放到程序同目录或设置 `LOCALDESKTOP_FFMPEG`。
- **Linux 截屏失败**：优先使用 X11 MIT-SHM，需运行在 X11 会话并具备显示访问权限；无 X11 时尝试 `screenshots` 回退。
- **Windows 无法控制任务管理器**：需要允许 UAC 提权；取消 UAC 时程序仍可运行，但受 Windows 权限隔离限制。
- **端口被占用**：默认端口 `18080`，禁用 `8080`；可通过 `--port` 或 `LOCALDESKTOP_PORT` 更换。
- **手机长按没有本地复制菜单**：这是有意设计，远程画面会屏蔽本机长按选中和复制，请在远端窗口内使用长按按住左键拖动选择、`复制 Ctrl+C`/`粘贴 Ctrl+V` 或右键菜单。

## 免责声明

1. 本项目仅用于合法授权的个人学习、局域网设备管理和远程协助场景。使用者应确保对目标设备拥有合法操作权限，不得用于未经授权的截屏、监控或远程控制。
2. 本软件通过 HTTP 和 WebSocket 在局域网中明文传输画面与控制指令，未内置 TLS（传输层安全）加密和身份认证。请仅在可信局域网使用，不要直接暴露到公网；由此产生的安全风险由使用者自行承担。
3. 远程控制、截屏、剪贴板/键盘输入等能力可能受操作系统权限、UAC、桌面环境、浏览器安全策略和网络环境影响，使用前请自行评估风险并做好备份。
4. 本项目按“现状”提供，不附带任何明示或暗示的担保；因使用或无法使用本软件造成的直接或间接损失，作者不承担责任。具体免责条款以 [Apache License 2.0](LICENSE) 为准。
5. 本项目可调用系统外部 FFmpeg 程序进行视频编码。FFmpeg 未随本项目打包，其行为与许可由 FFmpeg 本身及其构建版本决定；如自行分发 FFmpeg 二进制，请遵守对应 FFmpeg 构建的许可证要求。

## 开源协议

- 本项目采用 **Apache License 2.0** 发布，完整文本见 [LICENSE](LICENSE)，版权与第三方组件声明见 [NOTICE](NOTICE)。
- 第三方 Rust 依赖清单、版本、许可证、项目地址及完整许可证文本见 [THIRD_PARTY_LICENSES.txt](THIRD_PARTY_LICENSES.txt)，网页底部也提供在线查看（`/license`、`/licenses`）。
- 当前依赖检查结果：Linux 与 Windows 目标合计 191 个第三方组件（含传递依赖），均为宽松许可证（MIT、Apache-2.0、BSD-2-Clause、BSD-3-Clause、ISC、Zlib、0BSD、Unlicense、Unicode-3.0 等），未发现 GPL、AGPL、LGPL、MPL、SSPL 等强传染性或限制性许可证。
- 直接依赖包括：`anyhow`、`axum`、`enigo`、`futures-util`、`image`、`screenshots`（Apache-2.0）、`serde`、`serde_json`、`sysinfo`、`tokio`，以及平台相关的 `libc`、`x11-dl`（Linux）和 `windows-sys`（Windows）。
- 近期的截图按钮、VP9 视频编码、JPEG 自动回退等修改**未新增 Cargo 开源依赖**，仍使用现有依赖和标准库；仅新增对外部 FFmpeg 运行时的可选调用，未链接或打包 FFmpeg 代码。因此继续以 Apache License 2.0 发布不受影响。若未来新增依赖，请同步更新 `THIRD_PARTY_LICENSES.txt` 和页面依赖列表。
