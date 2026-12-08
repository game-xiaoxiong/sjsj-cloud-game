#!/usr/bin/env python3
"""启动入口（使用 conda labubu 环境）。

运行：
  /opt/path/python/labubu/bin/python run.py
  # 或指定端口：SJSJ_WEB_PORT=9000 /opt/path/python/labubu/bin/python run.py
"""
from app import config
from app.web.main import app

if __name__ == "__main__":
    import uvicorn
    uvicorn.run(app, host=config.HOST, port=config.PORT, log_level="info")
