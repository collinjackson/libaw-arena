FROM node:26-slim
WORKDIR /app
RUN npm install --no-audit --no-fund @node-rs/crc32@1.10.6
COPY bot.mjs .
CMD ["node", "bot.mjs"]
