# Lodestone's ov9282 camera driver: Raspberry Pi's driver plus lodestone-ov9282.patch.
# Fetches the exact upstream file the patch was made against, checks it, patches it and
# builds against a kernel's headers. Build on the camera, or set KDIR.
#   make            build ov9282.ko
#   make ov9282.c   only fetch and patch (needs internet once)
UPSTREAM := 01732af7d1a36410ecc9309658ffcce21e06bde9
SHA256   := e3cbe822bc9823eac88c218dcfc9464aa7cd31cd9c45a73864c7b77670ca4bef
URL      := https://raw.githubusercontent.com/raspberrypi/linux/$(UPSTREAM)/drivers/media/i2c/ov9282.c

obj-m += ov9282.o
KDIR ?= /lib/modules/$(shell uname -r)/build

all: ov9282.c
	$(MAKE) -C $(KDIR) M=$(CURDIR) modules

ov9282.c: lodestone-ov9282.patch
	curl -fsSL --retry 5 "$(URL)" -o upstream.c
	echo "$(SHA256)  upstream.c" | sha256sum -c --quiet
	patch -s -o $@ upstream.c lodestone-ov9282.patch

clean:
	rm -rf *.o *.ko *.mod *.mod.c .*.cmd .tmp_versions modules.order Module.symvers upstream.c ov9282.c

.PHONY: all clean
