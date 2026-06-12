# Bundled ffprobe Packaging

本目录用于存放 `vidman` 分发产物使用的内置 `ffprobe`。

当前仓库已经实现：

- 默认解析内置 `ffprobe` 路径：
  - 与 `vidman` 可执行文件同目录的 `ffprobe`
  - `../libexec/ffprobe`
  - 仓库 `vendor/ffprobe/<platform>/ffprobe`
  - `VIDMAN_FFPROBE` 显式覆盖
- `vam inspect` 在内置 `ffprobe` 缺失、不可执行或能力不足时失败并返回稳定错误。
- `vam organize --inspect-media` 在同样场景下降级为 warning 并继续生成 Plan。
- `macos-arm64` 已纳入从官方 FFmpeg 8.1.1 源码构建的项目专用 `ffprobe`。

## 构建方式

项目内置 `ffprobe` 必须从固定上游源码构建，不得复制来源不明的二进制，也不得要求普通用户安装 Homebrew。

当前构建脚本：

```sh
scripts/build-bundled-ffprobe.sh --platform macos-arm64
```

脚本会：

1. 下载官方源码包 `https://ffmpeg.org/releases/ffmpeg-8.1.1.tar.xz`，对应上游 Git tag `refs/tags/n8.1.1`。
2. 校验源码包 SHA-256。
3. 使用项目固定 configure 参数构建 `ffprobe`。
4. 写入 `vendor/ffprobe/<platform>/ffprobe`。
5. 输出二进制 SHA-256，供同步更新 `manifest.toml`。

当前 `macos-arm64` 构建使用 LGPL 配置，未启用 `--enable-gpl` 或 `--enable-nonfree`。许可证文本见：

```text
vendor/ffprobe/LICENSE-FFmpeg-LGPL-2.1.txt
```

## 发布前检查

每个平台发布前必须补齐真实产物和元数据：

1. 将来源明确的 `ffprobe` 放入目标平台目录。
2. 同步填写 `manifest.toml`：
   - 来源 URL
   - 版本
   - 许可证
   - 源码获取方式
   - 二进制 SHA-256
   - 目标平台
   - 构建/下载流程
3. 确认许可证与构建选项一致（LGPL/GPL 取决于构建方式）。
4. 不得提交来源不明、校验缺失或无法复现的二进制。

平台目录约定：

- `vendor/ffprobe/macos-arm64/ffprobe`
- `vendor/ffprobe/macos-x86_64/ffprobe`
- `vendor/ffprobe/linux-arm64/ffprobe`
- `vendor/ffprobe/linux-x86_64/ffprobe`
