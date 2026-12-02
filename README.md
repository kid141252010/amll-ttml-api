# AMLL TTML API

[AMLL TTML DataBase](https://github.com/amll-dev/amll-ttml-db) API 服务，提供 TTML 格式歌词的获取与搜索功能。

## API 接口

详细接口文档请参阅 <https://amll.dev/reference/http-api/overview>，
OpenAPI 规范见 <https://amll.dev/api/ttml/openapi.yaml>。

## 外部歌词库同步

支持 [ttml-hub](https://github.com/2755337087/ttml-hub) 和
[am-lyrics](https://github.com/Zennmn/am-lyrics)。启动时在 amll-db 首次同步结束后后台同步两个外部库，
此后默认每 6 小时重新读取索引，只下载新增或 SHA-256 变化的文件，并删除已下架条目。
每个来源独立处理失败；文件须通过 SHA-256 校验，am-lyrics 还须通过大小校验。

| 环境变量 | 默认值 / 用途 |
| --- | --- |
| `EXTERNAL_SYNC_ENABLED` | 默认启用；设为 `0` 或 `false` 禁用自动及手动外部同步 |
| `EXTERNAL_SYNC_INTERVAL_HOURS` | `6`，正整数小时；无效值使用默认间隔 |
| `EXTERNAL_SYNC_PROXY` | 外部同步专用代理，如 `socks5h://127.0.0.1:1082`；容器部署时宿主机代理应写为 `socks5h://host.docker.internal:1082`（依赖部署脚本的 `--add-host` 映射）；也支持 `http://` / `https://`；未设置、留空或配置失败时复用共享 client，仅作用于外部同步 |
| `TTML_HUB_BASE` | `https://2755337087.github.io/ttml-hub` |
| `AM_LYRICS_BASE` | `https://raw.githubusercontent.com/Zennmn/am-lyrics/main` |

可手动调用 `POST /api/v1/webhook/sync-external`（`Authorization: Bearer <SYNC_SECRET>`）或
`POST /api/v1/admin/sync-external`（`Authorization: Bearer <ADMIN_SECRET>`）。
可选 `?source=ttml-hub` 或 `?source=am-lyrics`，省略时同步两个来源；`/v1` 前缀同样支持。
响应 `data` 按来源返回 `added`、`updated`、`deleted`、`skipped`、`failed` 计数及可选 `error`。
管理页 `/admin` 的「同步外部歌词库」按钮使用相同管理接口。

查询 `source` 支持 `private`、`ttml-hub`、`am-lyrics`、`amll-db` 或 `all`（默认）。
优先级为 **private > ttml-hub = am-lyrics > amll-db**，同优先级继续使用原有匹配及时间排序规则。
旧 `source=public` 仍兼容映射至 amll-db，所有响应统一输出 `amll-db`；启动时自动迁移旧数据库。
外部条目的 ID 使用来源命名空间，已有公库与私库 ID 保持不变。

## 开发与运行

### 运行环境依赖

- [Rust](https://rustup.rs/)

### 本地开发运行

```bash
# 启动本地开发服务器（默认监听 0.0.0.0:3000）
cargo run

# 自定义启动端口
PORT=8080 cargo run
```

### 构建与部署

#### 1. 直接构建

```bash
# 构建 Release 版本
cargo build --release

# 运行二进制文件
./target/release/amll-ttml-api
```

#### 2. Docker 部署

##### 使用预构建镜像

直接使用从 GitHub Container Registry 发布的官方镜像：

```bash
mkdir -p data

docker run -d \
  --name amll-ttml-api \
  --restart unless-stopped \
  -p 3000:3000 \
  -v $(pwd)/data:/data \
  ghcr.io/amll-dev/amll-ttml-api:latest
```

或使用 `docker compose` 一键启动：

```bash
docker compose up -d
```

##### 本地构建镜像

```bash
# 构建 Docker 镜像
docker build -t amll-ttml-api .

# 运行 Docker 容器
docker run -d -p 3000:3000 -v $(pwd)/data:/data --name amll-ttml-api amll-ttml-api
```

## 许可

本项目采用 MIT 或 Apache-2.0 双许可证。

- [MIT License](./LICENSE-MIT)
- [Apache License 2.0](./LICENSE-APACHE)
