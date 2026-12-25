# Shows the pictures in views.gz over and over. Each is 1280x800, one byte a pixel.
cd /run/qemu
gzip -dc views.gz > /dev/shm/views
n=$(($(stat -c %s /dev/shm/views) / 1024000))
while :; do
	i=0
	while [ $i -lt $n ]; do
		dd if=/dev/shm/views of=/dev/fake-camera bs=1024000 skip=$i count=1 status=none
		i=$((i + 1))
		sleep 0.1
	done
done
