// SPDX-License-Identifier: GPL-2.0-only
/*
 * A pretend OV9281 and Raspberry Pi 5 camera receiver, for testing the device image in QEMU.
 *
 * The chip sits on a pretend I2C bus, so Lodestone's real ov9282 driver runs on top of it. The
 * receiver has the names and links that Lodestone looks for on rp1-cfe. What the camera sees is
 * whatever 1280x800 gray picture was last written to /dev/fake-camera.
 *
 * Moves of the strip take effect when the next frame starts. The real sensor's own timing, and
 * what a badly timed move does to its picture, can only be tested on the real thing.
 */
#include <linux/delay.h>
#include <linux/hrtimer.h>
#include <linux/i2c.h>
#include <linux/kthread.h>
#include <linux/miscdevice.h>
#include <linux/module.h>
#include <linux/of.h>
#include <linux/platform_device.h>
#include <linux/vmalloc.h>
#include <media/media-device.h>
#include <media/v4l2-async.h>
#include <media/v4l2-ctrls.h>
#include <media/v4l2-device.h>
#include <media/v4l2-event.h>
#include <media/v4l2-fwnode.h>
#include <media/v4l2-ioctl.h>
#include <media/videobuf2-v4l2.h>
#include <media/videobuf2-vmalloc.h>

#define WIDTH		1280
#define HEIGHT		800
#define PICTURE		(WIDTH * HEIGHT)
#define CHIP_ADDRESS	0x60
#define CHIP_ID		0x9281
#define PIXEL_RATE	200000000ULL	/* 8-bit */

#define REG_ID		0x300a
#define REG_STREAM	0x0100
#define REG_GROUP	0x3208
#define REG_EXPOSURE	0x3500	/* 3 bytes, in 1/16 lines */
#define REG_GAIN	0x3509	/* in 1/16 */
#define REG_Y_START	0x3802
#define REG_ROWS	0x380a
#define REG_HTS		0x380c
#define REG_VTS		0x380e
#define REG_FORMAT_1	0x3820
#define FLIP		BIT(2)
#define GROUP_MAX	32
/* Exposure lines times gain that shows the picture as it is; less is darker */
#define FULL_LIGHT	(100 * 16)

enum { CSI2_SINK, CSI2_SOURCE = 4, CSI2_PADS = 8 };
enum { FE_STREAM, FE_CONFIG, FE_IMAGE0, FE_IMAGE1, FE_STATS, FE_PADS };

/* Receiver parts that Lodestone only switches off */
static const char * const idle_names[] = {
	"rp1-cfe-embedded", "rp1-cfe-fe_image0", "rp1-cfe-fe_image1",
	"rp1-cfe-fe_stats", "rp1-cfe-fe_config",
};
enum { EMBEDDED, IMAGE0, IMAGE1, STATS, CONFIG, IDLE_COUNT };

struct buffer {
	struct vb2_v4l2_buffer vb;
	struct list_head list;
};

struct camera {
	struct device *dev;

	struct i2c_adapter bus;
	spinlock_t chip_lock;
	u8 *regs;
	u16 at;				/* the register that reads continue from */
	bool recording;			/* writes go to the group */
	bool launched;			/* the group applies at the next frame */
	int group_len;
	struct { u16 reg; u8 value; } group[GROUP_MAX];

	struct miscdevice misc;
	struct mutex picture_lock;
	u8 *picture;

	struct media_device mdev;
	struct v4l2_device v4l2;
	struct v4l2_async_notifier notifier;
	struct v4l2_subdev *sensor;
	struct v4l2_subdev csi2;
	struct media_pad csi2_pads[CSI2_PADS];
	struct media_entity fe;
	struct media_pad fe_pads[FE_PADS];
	struct media_entity idle[IDLE_COUNT];
	struct media_pad idle_pads[IDLE_COUNT];

	struct video_device video;
	struct media_pad video_pad;
	struct mutex video_lock;
	struct vb2_queue queue;
	struct v4l2_pix_format format;
	spinlock_t buffers_lock;
	struct list_head buffers;
	struct task_struct *thread;
	u32 sequence;
	u32 light;			/* what the levels below are for */
	u8 levels[256];
};

/* ---- the chip ---- */

static void chip_write(struct camera *cam, u16 reg, u8 value)
{
	if (reg == REG_GROUP) {
		if (value == 0x00) {
			cam->recording = true;
			cam->launched = false;	/* like the real one, this drops an unused group */
			cam->group_len = 0;
		} else if (value == 0x10) {
			cam->recording = false;
		} else if (value == 0xa0) {
			cam->launched = true;
		}
		return;
	}
	if (!cam->recording) {
		cam->regs[reg] = value;
	} else if (!WARN_ON_ONCE(cam->group_len == GROUP_MAX)) {
		cam->group[cam->group_len].reg = reg;
		cam->group[cam->group_len++].value = value;
	}
}

static int bus_xfer(struct i2c_adapter *bus, struct i2c_msg *msgs, int count)
{
	struct camera *cam = i2c_get_adapdata(bus);
	unsigned int bytes = 0;
	int m, i;

	for (m = 0; m < count; m++) {
		struct i2c_msg *msg = &msgs[m];

		if (msg->addr != CHIP_ADDRESS)
			return -ENXIO;
		bytes += msg->len + 1;
		guard(spinlock_irqsave)(&cam->chip_lock);
		if (msg->flags & I2C_M_RD) {
			for (i = 0; i < msg->len; i++)
				msg->buf[i] = cam->regs[cam->at++];
			continue;
		}
		if (msg->len < 2)
			return -EIO;
		cam->at = msg->buf[0] << 8 | msg->buf[1];
		for (i = 2; i < msg->len; i++)
			chip_write(cam, cam->at++, msg->buf[i]);
	}
	/* 9 bits a byte at 400 kHz */
	usleep_range(bytes * 23, bytes * 25);
	return count;
}

static u32 bus_functionality(struct i2c_adapter *bus)
{
	return I2C_FUNC_I2C | I2C_FUNC_SMBUS_EMUL;
}

static const struct i2c_algorithm bus_algorithm = {
	.master_xfer = bus_xfer,
	.functionality = bus_functionality,
};

static u32 chip_16(struct camera *cam, u16 reg)
{
	return cam->regs[reg] << 8 | cam->regs[reg + 1];
}

/* ---- what it sees ---- */

static ssize_t picture_write(struct file *file, const char __user *from, size_t len, loff_t *pos)
{
	struct camera *cam = container_of(file->private_data, struct camera, misc);

	if (len != PICTURE)
		return -EINVAL;
	guard(mutex)(&cam->picture_lock);
	return copy_from_user(cam->picture, from, len) ? -EFAULT : len;
}

static const struct file_operations picture_fops = {
	.owner = THIS_MODULE,
	.write = picture_write,
};

/* ---- frames ---- */

/* Applies a launched group, then says how the sensor would read this frame. */
static u64 start_frame(struct camera *cam, u32 *top, u32 *rows, bool *on)
{
	u32 y, line;
	int i;

	guard(spinlock_irqsave)(&cam->chip_lock);
	if (cam->launched) {
		for (i = 0; i < cam->group_len; i++)
			cam->regs[cam->group[i].reg] = cam->group[i].value;
		cam->launched = false;
	}
	*on = cam->regs[REG_STREAM] & 1;
	*rows = clamp(chip_16(cam, REG_ROWS), 1U, (u32)HEIGHT);
	y = min(chip_16(cam, REG_Y_START), HEIGHT - *rows);
	/* The picture is the right way up when flipped, which is the driver's default. */
	*top = cam->regs[REG_FORMAT_1] & FLIP ? HEIGHT - *rows - y : y;
	/* The driver writes half the line length. */
	line = max(chip_16(cam, REG_HTS) * 2, (u32)WIDTH);
	return div64_u64((u64)line * max(chip_16(cam, REG_VTS), *rows) * NSEC_PER_SEC, PIXEL_RATE);
}

static void expose(struct camera *cam)
{
	u32 light;
	int i;

	scoped_guard(spinlock_irqsave, &cam->chip_lock) {
		light = (chip_16(cam, REG_EXPOSURE) << 8 | cam->regs[REG_EXPOSURE + 2]) >> 4;
		light = min(light * cam->regs[REG_GAIN], (u32)FULL_LIGHT);
	}
	if (light == cam->light)
		return;
	cam->light = light;
	for (i = 0; i < 256; i++)
		cam->levels[i] = i * light / FULL_LIGHT;
}

static void take_picture(struct camera *cam, u8 *to, u32 top, u32 rows)
{
	const u8 *from = cam->picture + top * WIDTH;
	u32 i;

	guard(mutex)(&cam->picture_lock);
	if (cam->light == FULL_LIGHT) {
		memcpy(to, from, rows * WIDTH);
		return;
	}
	for (i = 0; i < rows * WIDTH; i++)
		to[i] = cam->levels[from[i]];
}

static struct buffer *take_buffer(struct camera *cam)
{
	struct buffer *buf;

	guard(spinlock_irqsave)(&cam->buffers_lock);
	buf = list_first_entry_or_null(&cam->buffers, struct buffer, list);
	if (buf)
		list_del(&buf->list);
	return buf;
}

static int frames(void *data)
{
	struct camera *cam = data;
	ktime_t next = ktime_get();

	while (!kthread_should_stop()) {
		u64 started = ktime_get_ns(), period;
		struct buffer *buf;
		u32 top, rows;
		bool on;

		period = start_frame(cam, &top, &rows, &on);
		expose(cam);
		next = ktime_add_ns(next, period);
		/* The timestamp is the frame's start; its buffer is ready at the end. */
		set_current_state(TASK_INTERRUPTIBLE);
		if (!kthread_should_stop())
			schedule_hrtimeout(&next, HRTIMER_MODE_ABS);
		__set_current_state(TASK_RUNNING);
		if (ktime_ms_delta(ktime_get(), next) > 20)
			next = ktime_get();
		if (!on)
			continue;
		buf = take_buffer(cam);
		if (buf) {
			u8 *to = vb2_plane_vaddr(&buf->vb.vb2_buf, 0);
			u32 wanted = cam->format.height;

			take_picture(cam, to, top, min(rows, wanted));
			vb2_set_plane_payload(&buf->vb.vb2_buf, 0, cam->format.sizeimage);
			buf->vb.vb2_buf.timestamp = started;
			buf->vb.sequence = cam->sequence;
			buf->vb.field = V4L2_FIELD_NONE;
			vb2_buffer_done(&buf->vb.vb2_buf, rows == wanted ? VB2_BUF_STATE_DONE :
							  VB2_BUF_STATE_ERROR);
		}
		cam->sequence++;
	}
	return 0;
}

static int queue_setup(struct vb2_queue *q, unsigned int *buffers, unsigned int *planes,
		       unsigned int sizes[], struct device *devs[])
{
	struct camera *cam = vb2_get_drv_priv(q);

	if (*planes)
		return sizes[0] < cam->format.sizeimage ? -EINVAL : 0;
	*planes = 1;
	sizes[0] = cam->format.sizeimage;
	return 0;
}

static int queue_prepare(struct vb2_buffer *vb)
{
	struct camera *cam = vb2_get_drv_priv(vb->vb2_queue);

	return vb2_plane_size(vb, 0) < cam->format.sizeimage ? -EINVAL : 0;
}

static void queue_buffer(struct vb2_buffer *vb)
{
	struct camera *cam = vb2_get_drv_priv(vb->vb2_queue);
	struct buffer *buf = container_of(to_vb2_v4l2_buffer(vb), struct buffer, vb);

	guard(spinlock_irqsave)(&cam->buffers_lock);
	list_add_tail(&buf->list, &cam->buffers);
}

static void return_buffers(struct camera *cam, enum vb2_buffer_state state)
{
	struct buffer *buf;

	while ((buf = take_buffer(cam)))
		vb2_buffer_done(&buf->vb.vb2_buf, state);
}

static int queue_start(struct vb2_queue *q, unsigned int count)
{
	struct camera *cam = vb2_get_drv_priv(q);
	int err;

	err = video_device_pipeline_start(&cam->video, &cam->video.pipe);
	if (err)
		goto give_back;
	cam->sequence = 0;
	err = v4l2_subdev_call(cam->sensor, video, s_stream, 1);
	if (err)
		goto stop_pipeline;
	cam->thread = kthread_run(frames, cam, "fake-camera");
	if (!IS_ERR(cam->thread))
		return 0;
	err = PTR_ERR(cam->thread);
	v4l2_subdev_call(cam->sensor, video, s_stream, 0);
stop_pipeline:
	video_device_pipeline_stop(&cam->video);
give_back:
	return_buffers(cam, VB2_BUF_STATE_QUEUED);
	return err;
}

static void queue_stop(struct vb2_queue *q)
{
	struct camera *cam = vb2_get_drv_priv(q);

	kthread_stop(cam->thread);
	v4l2_subdev_call(cam->sensor, video, s_stream, 0);
	video_device_pipeline_stop(&cam->video);
	return_buffers(cam, VB2_BUF_STATE_ERROR);
}

static const struct vb2_ops queue_ops = {
	.queue_setup = queue_setup,
	.buf_prepare = queue_prepare,
	.buf_queue = queue_buffer,
	.start_streaming = queue_start,
	.stop_streaming = queue_stop,
};

/* ---- /dev/video ---- */

static void fit_format(struct v4l2_pix_format *f)
{
	*f = (struct v4l2_pix_format) {
		.width = WIDTH,
		.height = clamp(f->height, 1U, (u32)HEIGHT),
		.pixelformat = V4L2_PIX_FMT_GREY,
		.field = V4L2_FIELD_NONE,
		.colorspace = V4L2_COLORSPACE_RAW,
		.bytesperline = WIDTH,
	};
	f->sizeimage = f->bytesperline * f->height;
}

static int video_querycap(struct file *file, void *priv, struct v4l2_capability *cap)
{
	strscpy(cap->driver, "rp1-cfe");
	strscpy(cap->card, "rp1-cfe");
	return 0;
}

static int video_enum_fmt(struct file *file, void *priv, struct v4l2_fmtdesc *f)
{
	if (f->index)
		return -EINVAL;
	f->pixelformat = V4L2_PIX_FMT_GREY;
	return 0;
}

static int video_g_fmt(struct file *file, void *priv, struct v4l2_format *f)
{
	struct camera *cam = video_drvdata(file);

	f->fmt.pix = cam->format;
	return 0;
}

static int video_try_fmt(struct file *file, void *priv, struct v4l2_format *f)
{
	fit_format(&f->fmt.pix);
	return 0;
}

static int video_s_fmt(struct file *file, void *priv, struct v4l2_format *f)
{
	struct camera *cam = video_drvdata(file);

	if (vb2_is_busy(&cam->queue))
		return -EBUSY;
	fit_format(&f->fmt.pix);
	cam->format = f->fmt.pix;
	return 0;
}

static const struct v4l2_ioctl_ops video_ioctls = {
	.vidioc_querycap = video_querycap,
	.vidioc_enum_fmt_vid_cap = video_enum_fmt,
	.vidioc_g_fmt_vid_cap = video_g_fmt,
	.vidioc_try_fmt_vid_cap = video_try_fmt,
	.vidioc_s_fmt_vid_cap = video_s_fmt,
	.vidioc_reqbufs = vb2_ioctl_reqbufs,
	.vidioc_create_bufs = vb2_ioctl_create_bufs,
	.vidioc_prepare_buf = vb2_ioctl_prepare_buf,
	.vidioc_querybuf = vb2_ioctl_querybuf,
	.vidioc_qbuf = vb2_ioctl_qbuf,
	.vidioc_dqbuf = vb2_ioctl_dqbuf,
	.vidioc_expbuf = vb2_ioctl_expbuf,
	.vidioc_streamon = vb2_ioctl_streamon,
	.vidioc_streamoff = vb2_ioctl_streamoff,
};

static const struct v4l2_file_operations video_fops = {
	.owner = THIS_MODULE,
	.open = v4l2_fh_open,
	.release = vb2_fop_release,
	.poll = vb2_fop_poll,
	.mmap = vb2_fop_mmap,
	.unlocked_ioctl = video_ioctl2,
};

/* ---- the receiver's media graph ---- */

static int csi2_init_state(struct v4l2_subdev *sd, struct v4l2_subdev_state *state)
{
	int pad;

	for (pad = 0; pad < CSI2_PADS; pad++)
		*v4l2_subdev_state_get_format(state, pad) = (struct v4l2_mbus_framefmt) {
			.width = WIDTH,
			.height = HEIGHT,
			.code = MEDIA_BUS_FMT_Y8_1X8,
			.field = V4L2_FIELD_NONE,
			.colorspace = V4L2_COLORSPACE_RAW,
		};
	return 0;
}

static int csi2_set_fmt(struct v4l2_subdev *sd, struct v4l2_subdev_state *state,
			struct v4l2_subdev_format *f)
{
	*v4l2_subdev_state_get_format(state, f->pad) = f->format;
	return 0;
}

static const struct v4l2_subdev_internal_ops csi2_internal_ops = {
	.init_state = csi2_init_state,
};

static const struct v4l2_subdev_pad_ops csi2_pad_ops = {
	.get_fmt = v4l2_subdev_get_fmt,
	.set_fmt = csi2_set_fmt,
};

static const struct v4l2_subdev_ops csi2_ops = {
	.pad = &csi2_pad_ops,
};

static const struct media_entity_operations csi2_entity_ops = {
	.link_validate = v4l2_subdev_link_validate,
};

static int sensor_bound(struct v4l2_async_notifier *notifier, struct v4l2_subdev *sd,
			struct v4l2_async_connection *asc)
{
	struct camera *cam = container_of(notifier, struct camera, notifier);

	cam->sensor = sd;
	return media_create_pad_link(&sd->entity, 0, &cam->csi2.entity, CSI2_SINK,
				     MEDIA_LNK_FL_IMMUTABLE | MEDIA_LNK_FL_ENABLED);
}

static int sensor_complete(struct v4l2_async_notifier *notifier)
{
	struct camera *cam = container_of(notifier, struct camera, notifier);
	int err;

	/* Read by the driver's flip, exposure and strip controls */
	err = v4l2_device_register_subdev_nodes(&cam->v4l2);
	return err ?: media_device_register(&cam->mdev);
}

static const struct v4l2_async_notifier_operations notifier_ops = {
	.bound = sensor_bound,
	.complete = sensor_complete,
};

static int link_up(struct camera *cam)
{
	struct media_entity *csi2 = &cam->csi2.entity, *fe = &cam->fe, *idle = cam->idle;

	return media_create_pad_link(csi2, CSI2_SOURCE, &cam->video.entity, 0, 0) ?:
	       media_create_pad_link(csi2, CSI2_SOURCE, fe, FE_STREAM, 0) ?:
	       media_create_pad_link(csi2, CSI2_SOURCE + 1, &idle[EMBEDDED], 0, 0) ?:
	       media_create_pad_link(&idle[CONFIG], 0, fe, FE_CONFIG, 0) ?:
	       media_create_pad_link(fe, FE_IMAGE0, &idle[IMAGE0], 0, 0) ?:
	       media_create_pad_link(fe, FE_IMAGE1, &idle[IMAGE1], 0, 0) ?:
	       media_create_pad_link(fe, FE_STATS, &idle[STATS], 0, 0);
}

static int add_entities(struct camera *cam)
{
	int i, err;

	for (i = 0; i < CSI2_PADS; i++)
		cam->csi2_pads[i].flags = i < CSI2_SOURCE ? MEDIA_PAD_FL_SINK : MEDIA_PAD_FL_SOURCE;
	v4l2_subdev_init(&cam->csi2, &csi2_ops);
	cam->csi2.internal_ops = &csi2_internal_ops;
	cam->csi2.entity.ops = &csi2_entity_ops;
	cam->csi2.entity.function = MEDIA_ENT_F_VID_IF_BRIDGE;
	cam->csi2.flags = V4L2_SUBDEV_FL_HAS_DEVNODE;
	cam->csi2.owner = THIS_MODULE;
	strscpy(cam->csi2.name, "csi2");
	err = media_entity_pads_init(&cam->csi2.entity, CSI2_PADS, cam->csi2_pads) ?:
	      v4l2_subdev_init_finalize(&cam->csi2) ?:
	      v4l2_device_register_subdev(&cam->v4l2, &cam->csi2);
	if (err)
		return err;

	cam->fe.name = "pisp-fe";
	cam->fe.function = MEDIA_ENT_F_PROC_VIDEO_SCALER;
	for (i = 0; i < FE_PADS; i++)
		cam->fe_pads[i].flags = i <= FE_CONFIG ? MEDIA_PAD_FL_SINK : MEDIA_PAD_FL_SOURCE;
	err = media_entity_pads_init(&cam->fe, FE_PADS, cam->fe_pads) ?:
	      media_device_register_entity(&cam->mdev, &cam->fe);
	for (i = 0; i < IDLE_COUNT && !err; i++) {
		cam->idle[i].name = idle_names[i];
		cam->idle[i].function = MEDIA_ENT_F_IO_V4L;
		cam->idle_pads[i].flags = i == CONFIG ? MEDIA_PAD_FL_SOURCE : MEDIA_PAD_FL_SINK;
		err = media_entity_pads_init(&cam->idle[i], 1, &cam->idle_pads[i]) ?:
		      media_device_register_entity(&cam->mdev, &cam->idle[i]);
	}
	return err;
}

static int add_video(struct camera *cam)
{
	struct vb2_queue *q = &cam->queue;
	struct video_device *v = &cam->video;
	int err;

	q->type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
	q->io_modes = VB2_MMAP | VB2_DMABUF;
	q->drv_priv = cam;
	q->buf_struct_size = sizeof(struct buffer);
	q->ops = &queue_ops;
	q->mem_ops = &vb2_vmalloc_memops;
	q->timestamp_flags = V4L2_BUF_FLAG_TIMESTAMP_MONOTONIC | V4L2_BUF_FLAG_TSTAMP_SRC_SOE;
	q->lock = &cam->video_lock;
	q->min_queued_buffers = 1;
	q->dev = cam->dev;
	err = vb2_queue_init(q);
	if (err)
		return err;

	cam->format.height = HEIGHT;
	fit_format(&cam->format);
	strscpy(v->name, "rp1-cfe-csi2_ch0");
	v->fops = &video_fops;
	v->ioctl_ops = &video_ioctls;
	v->release = video_device_release_empty;
	v->v4l2_dev = &cam->v4l2;
	v->queue = q;
	v->lock = &cam->video_lock;
	v->device_caps = V4L2_CAP_VIDEO_CAPTURE | V4L2_CAP_STREAMING | V4L2_CAP_IO_MC;
	cam->video_pad.flags = MEDIA_PAD_FL_SINK;
	video_set_drvdata(v, cam);
	return media_entity_pads_init(&v->entity, 1, &cam->video_pad) ?:
	       video_register_device(v, VFL_TYPE_VIDEO, -1);
}

static int wait_for_sensor(struct camera *cam)
{
	struct v4l2_async_connection *asc;
	struct fwnode_handle *ep;

	ep = fwnode_graph_get_endpoint_by_id(dev_fwnode(cam->dev), 0, 0, 0);
	if (!ep)
		return -ENOENT;
	v4l2_async_nf_init(&cam->notifier, &cam->v4l2);
	asc = v4l2_async_nf_add_fwnode_remote(&cam->notifier, ep, struct v4l2_async_connection);
	fwnode_handle_put(ep);
	if (IS_ERR(asc))
		return PTR_ERR(asc);
	cam->notifier.ops = &notifier_ops;
	return v4l2_async_nf_register(&cam->notifier);
}

static int add_bus(struct camera *cam)
{
	cam->regs[REG_ID] = CHIP_ID >> 8;
	cam->regs[REG_ID + 1] = CHIP_ID & 0xff;
	cam->bus.owner = THIS_MODULE;
	cam->bus.algo = &bus_algorithm;
	cam->bus.dev.parent = cam->dev;
	cam->bus.dev.of_node = of_get_child_by_name(cam->dev->of_node, "i2c");
	strscpy(cam->bus.name, "fake camera");
	i2c_set_adapdata(&cam->bus, cam);
	return devm_i2c_add_adapter(cam->dev, &cam->bus);
}

/* It's never unloaded: the VM just stops. So nothing is taken apart, not even after an error. */
static int fake_camera_probe(struct platform_device *pdev)
{
	struct camera *cam = kzalloc(sizeof(*cam), GFP_KERNEL);

	if (!cam)
		return -ENOMEM;
	cam->dev = &pdev->dev;
	cam->regs = kzalloc(0x10000 + 1, GFP_KERNEL);
	cam->picture = vzalloc(PICTURE);
	cam->light = U32_MAX;
	if (!cam->regs || !cam->picture)
		return -ENOMEM;
	spin_lock_init(&cam->chip_lock);
	spin_lock_init(&cam->buffers_lock);
	mutex_init(&cam->picture_lock);
	mutex_init(&cam->video_lock);
	INIT_LIST_HEAD(&cam->buffers);

	cam->misc.minor = MISC_DYNAMIC_MINOR;
	cam->misc.name = "fake-camera";
	cam->misc.fops = &picture_fops;
	cam->misc.mode = 0222;

	cam->mdev.dev = cam->dev;
	strscpy(cam->mdev.model, "rp1-cfe");
	media_device_init(&cam->mdev);
	cam->v4l2.mdev = &cam->mdev;
	return v4l2_device_register(cam->dev, &cam->v4l2) ?:
	       add_entities(cam) ?:
	       add_video(cam) ?:
	       link_up(cam) ?:
	       wait_for_sensor(cam) ?:
	       misc_register(&cam->misc) ?:
	       add_bus(cam);
}

static const struct of_device_id fake_camera_match[] = {
	{ .compatible = "lodestone,fake-camera" },
	{}
};
MODULE_DEVICE_TABLE(of, fake_camera_match);

static struct platform_driver fake_camera_driver = {
	.probe = fake_camera_probe,
	.driver = {
		.name = "fake-camera",
		.of_match_table = fake_camera_match,
		.suppress_bind_attrs = true,
	},
};
module_platform_driver(fake_camera_driver);

MODULE_DESCRIPTION("Pretend OV9281 and Raspberry Pi 5 camera receiver");
MODULE_LICENSE("GPL");
