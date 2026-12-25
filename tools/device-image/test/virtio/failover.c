// SPDX-License-Identifier: GPL-2.0-only
/* virtio_net wants these for a feature that the test doesn't use. */
#include <linux/err.h>
#include <linux/module.h>
#include <net/net_failover.h>

struct failover *net_failover_create(struct net_device *dev)
{
	return ERR_PTR(-EOPNOTSUPP);
}
EXPORT_SYMBOL_GPL(net_failover_create);

void net_failover_destroy(struct failover *failover)
{
}
EXPORT_SYMBOL_GPL(net_failover_destroy);
