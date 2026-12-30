# 15 · 自建同步服务端部署指引（`snipark-server`）

`snipark-server` 是独立于桌面客户端的零知识密文同步中继服务端（`axum` + `tokio` + `rusqlite`）。服务端只存储加密信封、密文批次与密文附件，不索引明文，也不保存设备 Bearer Token 明文（仅存 SHA-256 哈希）。

### 快速启动（Docker Compose）

1. 生成初始化共享令牌（至少 16 字符，切勿提交到仓库）：
   ```bash
   echo "SNIPARK_BOOTSTRAP_TOKEN=$(openssl rand -hex 24)" > docker/.env
   ```
2. 启动服务（默认仅绑定 `127.0.0.1:8787`，建议通过 Caddy / Nginx 终止 TLS）：
   ```bash
   docker compose -f docker/docker-compose.yml up -d --build
   ```
3. 验证健康状态：
   ```bash
   curl http://127.0.0.1:8787/v1/health
   ```

### 反向代理与 TLS（Caddy 示例）

```caddyfile
sync.example.com {
    reverse_proxy 127.0.0.1:8787 {
        flush_interval -1
    }
}
```

### 容量限制与安全选项

* `SNIPARK_BIND`：监听地址（默认 `0.0.0.0:8787`）。
* `SNIPARK_DATA_DIR`：SQLite 数据库与密文附件持久卷（默认 `/data`）。
* `SNIPARK_BOOTSTRAP_TOKEN`：注册新设备使用的共享令牌（至少 16 字符）。
* `SNIPARK_MAX_ATTACHMENT_MB`：单个密文附件大小上限（默认 `64`，范围 `1–512`）。

### 备份、恢复与密钥轮换

* **备份**：定期停机或使用 SQLite `.backup` 备份 `/data/snipark-server.db` 并同步复制 `/data/attachments/`。
* **恢复**：在干净数据卷还原数据库与附件目录后重启容器；客户端按原有恢复密钥和设备 Token 继续增量拉取。
* **设备撤销**：在客户端「设置 → 同步」中撤销设备会同时调用 `DELETE /v1/devices/{id}` 并触发端到端组密钥轮换（`key_epoch + 1`）；先前已被撤销设备下载的副本无法远程抹除。
* **局限说明**：服务端虽无法解密剪贴板正文，但仍可能观察到设备活跃时间、请求频率与密文体积。
