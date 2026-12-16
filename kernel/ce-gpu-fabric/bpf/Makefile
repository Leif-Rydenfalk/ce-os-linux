# [neon] Build ce_net_steer.o eBPF object for ce-os Linux kernels
# author: neon

CLANG ?= clang
ARCH  ?= $(shell uname -m | sed 's/x86_64/x86/;s/aarch64/arm64/')
MULTIARCH_INC := $(shell test -d /usr/include/$$(uname -m)-linux-gnu && echo -I/usr/include/$$(uname -m)-linux-gnu)
BPF_CFLAGS := -O2 -g -target bpf -D__TARGET_ARCH_$(ARCH) $(MULTIARCH_INC) -Wall -Wextra

all: ce_net_steer.o

ce_net_steer.o: ce_net_steer.c
	$(CLANG) $(BPF_CFLAGS) -c ce_net_steer.c -o ce_net_steer.o

clean:
	rm -f ce_net_steer.o

.PHONY: all clean
