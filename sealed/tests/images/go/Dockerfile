FROM golang:1.25-alpine AS build
COPY bot.go /src/
RUN cd /src && CGO_ENABLED=0 go build -o /bot bot.go
FROM scratch
COPY --from=build /bot /bot
ENTRYPOINT ["/bot"]
