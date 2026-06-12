# Video Asset Manager 使用说明

Video Asset Manager 是一个面向本地视频资产整理的命令行工具。主命令是
`vidman`，短命令是 `vam`。

它的核心目标是把混乱的视频目录整理成 Plex、Jellyfin、Emby、Infuse 和
VidHub 等媒体服务器更容易识别的目录结构。所有会修改媒体文件的操作都会先生成
Plan，预览、确认并重新校验后才执行。

## 当前可用功能

- 递归扫描本地视频目录。
- 自动推断电影或剧集类型，并在交互模式中让用户确认。
- 从文件名和目录名解析作品名、年份、季号、集号和版本标签。
- 支持 TMDB 搜索、metadata JSON/TOML、NFO 和手动输入元数据。
- TMDB API Key / Token 可在 `organize` 流程中输入，验证通过后保存到本机配置。
- 支持电影和剧集标准命名，包括季目录、集号、多版本标签、字幕、海报和 NFO。
- 支持生成 Kodi 兼容 NFO，并通过 Plan 写入 `movie.nfo` 或 `tvshow.nfo`。
- 支持下载 TMDB 海报，并通过 Plan 写入作品目录。
- 使用项目内置 `ffprobe` 检测分辨率、视频编码、音频编码、声道和语言，并可加入文件名后缀。
- 支持批量重命名，包括查找替换、正则、前缀、后缀和序号。
- 支持 human、JSON 和 NDJSON 输出。
- 支持配置查看、校验、读写和备份。

## 安装

要求：

- macOS。
- 已安装 Rust 工具链和 Git。
- Apple Silicon macOS 可直接使用仓库内置 ffprobe，不需要安装 Homebrew 或 FFmpeg。

一键安装：

```sh
curl -fsSL https://raw.githubusercontent.com/Linlinliny/Video-Asset-Manager/main/scripts/install.sh | bash
```

这条命令会自动下载 GitHub 仓库、编译安装 `vam`/`vidman`，并把项目内置的 Apple
Silicon macOS `ffprobe` 放到 `~/.cargo/bin/ffprobe`。用户不需要手动下载或保留仓库。

如需指定仓库或分支：

```sh
curl -fsSL https://raw.githubusercontent.com/Linlinliny/Video-Asset-Manager/main/scripts/install.sh | VIDMAN_REPO_URL=https://github.com/Linlinliny/Video-Asset-Manager.git VIDMAN_REF=main bash
```

安装完成后可使用：

```sh
vam --help
vidman --help
```

开发者需要保留源码时，可以手动克隆仓库后安装：

```sh
git clone https://github.com/Linlinliny/Video-Asset-Manager.git
cd Video-Asset-Manager
cargo build --release
cargo install --path crates/vidman-cli
cp vendor/ffprobe/macos-arm64/ffprobe "$HOME/.cargo/bin/ffprobe"
```

## 快速开始

初始化本地配置：

```sh
vam init --offline --skip-webdav
```

扫描目录：

```sh
vam scan "/path/to/incoming"
```

交互式整理目录并生成元数据：

```sh
vam organize "/path/to/incoming"
```

`vam "/path/to/incoming"` 等同于 `vam organize "/path/to/incoming"`。

只生成 Plan，不立即执行：

```sh
vam organize "/path/to/incoming" --plan-only
```

使用本地元数据文件并在非交互模式生成 Plan：

```sh
vam organize "/path/to/incoming" \
  --offline \
  --non-interactive \
  --metadata-file "/path/to/metadata.json" \
  --no-inspect-media \
  --plan-only
```

## organize 整理流程

`organize` 会按以下流程工作：

1. 扫描输入目录中的视频、字幕、图片、NFO 和常见附件。
2. 自动推断类型，例如剧集或电影，并要求用户确认。
3. 根据文件名自动解析作品名。
4. 选择元数据来源：

```text
已根据文件自动解析作品名，请选择元数据来源：
  1. 使用此[作品名]搜索 TMDB
  2. 输入作品名搜索
  3. 自定义元数据（跳过 TMDB）
```

选择自定义元数据后，可继续选择手动输入或文件导入。文件导入支持 metadata
JSON/TOML 和 NFO。

5. 确认作品名、年份、TMDB ID、描述、类型标签、海报和 NFO。
6. 选择是否使用 ffprobe 检测媒体规格并加入文件名后缀。
7. 生成 Plan 并显示移动、写入、下载和删除操作。
8. 用户确认元数据、命名和目标路径。
9. 用户再次确认后执行 Plan。

## 输出目录规则

输入路径是待整理的母文件夹。整理时，标准作品目录会创建在母文件夹的父级。

例如：

```text
测试/第1季_副本/
```

整理后会在 `测试/` 下创建：

```text
测试/海绵宝宝 (1999) {tmdb-387}/
测试/海绵宝宝 (1999) {tmdb-387}/Season 01/
```

已识别的视频、字幕、海报和 NFO 会进入标准作品目录。无法归属、需要人工处理或用户选择待处理的剩余内容，会进入：

```text
Pending/[作品名]/[原始文件夹名]/
```

如果原目录只剩 `.DS_Store` 这类已知系统残留文件，工具会在 Plan 中显示并清理这些残留，然后删除空的原目录。普通未知文件不会被静默删除。

## ffprobe 媒体检测

`inspect` 命令可以直接查看媒体规格：

```sh
vam inspect "/path/to/video.mp4"
vam inspect "/path/to/video.mp4" --output json
```

`organize` 中可选择是否检测媒体规格：

```sh
vam organize "/path/to/incoming" --inspect-media
vam organize "/path/to/incoming" --no-inspect-media
```

在非交互模式下，必须显式提供 `--inspect-media` 或 `--no-inspect-media`。

内置 ffprobe 查找顺序：

1. `VIDMAN_FFPROBE`
2. `vidman` 可执行文件同目录的 `ffprobe`
3. `../libexec/ffprobe`
4. `vendor/ffprobe/<platform>/ffprobe`

当前仓库已包含 `vendor/ffprobe/macos-arm64/ffprobe`，它由项目脚本从官方
FFmpeg 8.1.1 源码构建，不依赖 Homebrew。

校验内置 ffprobe：

```sh
scripts/verify-bundled-ffprobe.sh macos-arm64
```

重新构建当前平台 ffprobe：

```sh
scripts/build-bundled-ffprobe.sh --platform macos-arm64
```

## Plan、确认和执行

所有媒体文件写操作都会进入 Plan。Plan 会保存操作列表、依赖、源文件快照、目标路径、预条件和反向操作信息。

查看 Plan：

```sh
vam plan show PLAN_PATH
```

确认 Plan：

```sh
vam plan confirm PLAN_PATH
```

确认后会得到一次性 `confirmation_token`。执行：

```sh
vam apply PLAN_PATH \
  --non-interactive \
  --confirmation-token TOKEN \
  --idempotency-key UNIQUE_KEY
```

执行前工具会重新校验 Plan 摘要、确认令牌、源文件快照、目标不存在条件和后端身份。默认不覆盖已有文件。

## 批量重命名

示例：

```sh
vam rename "/path/to/files" \
  --regex 'Episode_(\d+)' \
  --replacement 'S01E$1' \
  --plan-only
```

批量重命名同样使用 Plan。涉及文件名互换或目标名称重叠时，会使用安全的两阶段操作，避免覆盖。

## 配置

查看配置：

```sh
vam config show
```

读取单个字段：

```sh
vam config get metadata.providers.tmdb.token
```

设置 TMDB Token：

```sh
vam config set metadata.providers.tmdb.token YOUR_TOKEN
```

校验配置：

```sh
vam config validate
```

TMDB API Key / Token 是用户自带 Provider Key，可以保存到：

```text
metadata.providers.tmdb.token
```

配置展示、导出、日志、Plan 和诊断输出会对该字段脱敏。除 TMDB Provider Key
外，明文密码、Cookie、Authorization Header、WebDAV secret、API/admin token
等授权凭据不得写入普通配置。

## 输出模式

默认输出面向人类阅读：

```sh
vam scan "/path/to/incoming"
```

JSON 输出：

```sh
vam scan "/path/to/incoming" --output json
```

NDJSON 输出：

```sh
vam scan "/path/to/incoming" --output ndjson
```

机器可读输出只使用稳定字段；交互提示、进度和诊断信息写入 stderr。

## 常用命令

```sh
vam init
vam scan "/path/to/incoming"
vam search "海绵宝宝"
vam organize "/path/to/incoming"
vam rename "/path/to/files" --help
vam inspect "/path/to/video.mp4"
vam plan show PLAN_PATH
vam plan confirm PLAN_PATH
vam apply PLAN_PATH --confirmation-token TOKEN --idempotency-key KEY
vam config show
vam cache --help
vam logs --help
vam database --help
vam server --help
vam mcp --help
```

## 开发和测试覆盖

开发或黑盒测试时，可以覆盖 TMDB API base URL：

```sh
VIDMAN_TMDB_API_URL=http://127.0.0.1:18080 vam search "海绵宝宝"
```

该环境变量只影响当前进程，不写回配置。

开发或故障排查时，可以覆盖 ffprobe：

```sh
VIDMAN_FFPROBE=/abs/path/to/ffprobe vam inspect "/path/to/video.mp4"
```

普通用户流程默认使用项目内置 ffprobe。

## 文档维护规则

根目录 `README.md` 是用户使用说明书。每次新增功能、修改功能、调整命令参数、输出契约、目录结构或安全规则时，必须同步更新本文件。

用户视角完整流程同步维护在 `planning/README_FOR_USER.md`。规范性需求、设计约束和后续开发范围以 `planning/README.md` 与 `planning/REQUIREMENTS.md` 为准。
