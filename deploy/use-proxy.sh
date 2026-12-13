#!/usr/bin/env bash
# 为当前 shell 注入用户偏好的境外网络代理。
# 用法：source deploy/use-proxy.sh
# 仅设置标准代理环境变量，不写入任何凭据。

WITCODE_LAN_PROXY="http://192.168.20.90:7890"
WITCODE_LOCAL_PROXY="http://127.0.0.1:7890"

if curl -sS -o /dev/null --max-time 5 -x "$WITCODE_LAN_PROXY" https://github.com 2>/dev/null; then
  WITCODE_PROXY="$WITCODE_LAN_PROXY"
elif curl -sS -o /dev/null --max-time 5 -x "$WITCODE_LOCAL_PROXY" https://github.com 2>/dev/null; then
  WITCODE_PROXY="$WITCODE_LOCAL_PROXY"
else
  echo "未发现可用代理，请检查 192.168.20.90:7890 或 127.0.0.1:7890" >&2
  return 1 2>/dev/null || exit 1
fi

export HTTPS_PROXY="$WITCODE_PROXY"
export HTTP_PROXY="$WITCODE_PROXY"
export ALL_PROXY="$WITCODE_PROXY"
export https_proxy="$WITCODE_PROXY"
export http_proxy="$WITCODE_PROXY"
export all_proxy="$WITCODE_PROXY"
echo "代理已设置：$WITCODE_PROXY"
