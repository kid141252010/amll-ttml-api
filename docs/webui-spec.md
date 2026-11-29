# Web UI 规格：搜索页 + 管理页

## 背景

`amll-ttml-api` 目前是纯 JSON API。需要加一个极简 Web UI：
- 公开搜索页 `/`：搜歌词、看结果、下载 TTML
- 管理页 `/admin`：上传私库歌词、同步外部歌词库（Bearer ADMIN_SECRET）

## 现有 API（不要改行为，只调用）

- `GET /api/v1/lyrics/search`：参数 `q`（全局关键词）、`musicName`、`artistName`、`albumName`、`lyricText`、`authorId`、`authorUsername`（至少一个非空，否则 400）；`source=private|ttml-hub|am-lyrics|amll-db|all`（默认 all，区分大小写；`public` 兼容映射为 `amll-db`）；`page`（从 1 起，默认 1）、`pageSize`（默认 50，上限 100）。**search 只有页码分页、不支持 `cursor`**：`cursor` / `before` / `sort` / `order` / `since` / `until` / `hasId` / `missingId` 是 `/lyrics/list` 专有参数，传给 search 会 400。返回 `{"status":200,"data":{"items":[...],"pagination":{"page","pageSize","total","totalPages","hasMore"}}}`，item 含 `id`、`filename`、`source`、`musicNames`、`artistNames`、`albumNames`、`matchContext.snippet` 等。
- `GET /api/v1/lyrics/get?id=<id>`：取单首歌词全文（含 `raw_ttml`）。
- `cursor` 游标分页只在 `GET /api/v1/lyrics/list` 上提供（仅 `sort=createdAt`，且必须显式指定一个来源，例如 `source=private` 或 `source=amll-db`），本 UI 不使用。
- LRCLIB 兼容端点（本 UI 不使用，记录在此备查）：`GET /api/v1/lrclib/get` 接受 LRCLIB 原版的 `duration` 参数但**不参与匹配**（只按 `track_name` + `artist_name` + 可选 `album_name`）；`GET /api/v1/lrclib/search` 与 `/lrclib/get` 额外支持本服务扩展的 `source=private|ttml-hub|am-lyrics|amll-db|all`，`/lrclib/search` 还支持 `page` / `pageSize`（规则同 `/lyrics/search`）。
- `POST /api/v1/admin/sync-external`：Header `Authorization: Bearer <ADMIN_SECRET>`；可选 `source=ttml-hub|am-lyrics`，省略时同步两源；成功 `{"status":200,"data":{"ttml-hub":{"added":0,"updated":0,"deleted":0,"skipped":0,"failed":0},"am-lyrics":{...}}}`。每源独立报告结果，整源失败时附带 `error` 字符串。
- `POST /api/v1/admin/lyrics`：multipart，字段 `filename`（文本）+ `file`（文件）；Header `Authorization: Bearer <ADMIN_SECRET>`；成功 `{"status":200,"data":{"id":...,"filename":...,"source":"private"}}`；密钥错 401。

## 实现要求

1. **静态文件嵌入**：新增 `rust-embed` 依赖，把 `web/` 目录（`index.html`、`admin.html`、`app.js`、`style.css` 等）编译进二进制，单文件部署、运行时无外部文件依赖。Dockerfile 如需同步请一并改（`web/` 在构建上下文内即可）。
2. **路由**（挂在根 router，不在 `/v1` 或 `/api/v1` 下，放在 fallback 之前）：
   - `GET /` → `index.html`
   - `GET /admin` → `admin.html`
   - 静态资源按路径 serve（`rust-embed` + `mime_guess` 或等价方案）。
   - `/admin` 不从公开页链接（低调处理），**不做服务端鉴权**——真正的鉴权由上传 API 的 Bearer 保证。
3. **搜索页 `/`**：表单含 q / musicName / artistName / albumName / lyricText（至少填一项，前端校验）；source 下拉（all/amll-db/ttml-hub/am-lyrics/private，默认 all）；结果卡片概览直接展示歌名、歌手、专辑、source 徽标（private 高亮）、网易云音乐 ID、QQ 音乐 ID、Apple Music ID、Spotify ID、ISRC、制作者、文件名和匹配片段。平台 ID 使用搜索响应里的元数据，无需点击展开或请求 get 接口；仅展示非空字段，同一平台的多个 ID 用 ` / ` 分隔。信息栏与“复制信息”按钮共用 `infoRows()`，复制结果包含全部平台 ID，制作者以纯文本用户名复制、页面中链接到 GitHub。卡片提供独立的“复制信息”“下载 .ttml”“歌词预览”按钮，只有预览按钮控制 TTML 的展开与收起；点击或选择信息栏文本不会切换预览。下载和首次预览按需调用 get 接口并共享歌词缓存，预览区不重复显示平台 ID。pageSize=20，上一页/下一页用 `page` 页码翻页（翻页时保持用户选的 source 与检索条件），按 `pagination.hasMore` / `totalPages` 决定按钮可用性。
4. **管理页 `/admin`**：顶部 ADMIN_SECRET 密码框（只存 sessionStorage，不进 localStorage）；上传表单：文件选择（.ttml）、filename 文本框（默认取所选文件名、可改）；提交 multipart 到 `/api/v1/admin/lyrics`；成功显示 id/filename/source，失败显示服务端错误信息（401 时提示密钥错误）；上传后提供"按歌名搜索确认"或"按 id 查看"快捷按钮。另有「同步外部歌词库」按钮，可选择全部外部来源或单个 `ttml-hub` / `am-lyrics`，用同一个密钥调用 `POST /api/v1/admin/sync-external?source=...`，同步期间禁用按钮，完成后分别展示新增、更新、删除、跳过、失败计数与各源错误。
5. **前端**：纯 HTML/CSS/JS，不引入框架；fetch 调 `/api/v1/...`；页面中文；移动端可用。
6. **约束**：不改现有 API 行为；`cargo test` 全过；`cargo clippy --all-targets` 零警告；分支 `feat/webui`（已切好）。

## 验收

- `cargo test` 通过、`cargo clippy --all-targets` 零警告
- 本地起服务：`/` 可搜索翻页、source 过滤生效；`/admin` 不输密钥上传报 401，输对密钥上传成功且 source=private
