# The Pi's kernel is built without these, so they're built as if it had them
ccflags-y := -DCONFIG_VIRTIO=1 -DCONFIG_VIRTIO_ANCHOR=1
obj-m += virtio_core.o virtio_ring.o virtio_mmio.o virtio_blk.o virtio_net.o
virtio_core-y := virtio.o virtio_anchor.o failover.o
