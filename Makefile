# 定义Rust项目目录（可根据实际情况修改）
RUST_PROJECT_DIR ?= .
# 定义二进制目标名称（如果项目有多个bin，可在此指定）
BINARY_NAME ?= LocalDesktop

# 默认目标：显示帮助信息
.DEFAULT_GOAL := help

# 检查代码
check:
	@echo "正在检查 $(RUST_PROJECT_DIR) ..."
	@cd $(RUST_PROJECT_DIR) && cargo check


# 构建debug版本
build:
	@echo "正在编译 $(RUST_PROJECT_DIR) 的debug版本..."
	@cd $(RUST_PROJECT_DIR) && cargo build

# 构建release版本
release:
	@echo "正在编译 $(RUST_PROJECT_DIR) 的release版本..."
	@cd $(RUST_PROJECT_DIR) && cargo build --release

# 构建release版本
release-windows:
	@echo "正在编译 $(RUST_PROJECT_DIR) 的release版本..."
	@cd $(RUST_PROJECT_DIR) && cargo build --target x86_64-pc-windows-gnu --release

# 运行debug版本
run:
	@echo "正在运行 $(RUST_PROJECT_DIR) 的debug版本..."
	@cd $(RUST_PROJECT_DIR) && cargo run --bin $(BINARY_NAME)

# 运行release版本
run-release:
	@echo "正在运行 $(RUST_PROJECT_DIR) 的release版本..."
	@cd $(RUST_PROJECT_DIR) && cargo run --bin $(BINARY_NAME) --release

# 运行测试
test:
	@echo "正在测试 $(RUST_PROJECT_DIR)..."
	@cd $(RUST_PROJECT_DIR) && cargo test

# 清理构建产物
clean:
	@echo "正在清理 $(RUST_PROJECT_DIR) 的构建产物..."
	@cd $(RUST_PROJECT_DIR) && cargo clean

# 显示帮助信息
help:
	@echo "Rust项目目录: RUST_PROJECT_DIR=$(RUST_PROJECT_DIR)"
	@echo "二进制名称: BINARY_NAME=$(BINARY_NAME)"
	@echo "可用命令:"
	@echo "  make build         - 编译debug版本"
	@echo "  make release       - 编译release版本"
	@echo "  make run           - 运行debug版本"
	@echo "  make run-release   - 运行release版本"
	@echo "  make test          - 运行测试"
	@echo "  make clean         - 清理构建产物"
	@echo "  make help          - 显示帮助信息"
	@echo "  make check         - 检查代码"

# 声明伪目标（避免与同名文件冲突）
.PHONY: build release run run-release test clean help check