#!/bin/sh
# Runs in the container. NAME, GAIN and YAW are its settings.
set -e
mkdir -p /home/cam/.config/lodestone /home/cam/.ssh
cp /key.pub /home/cam/.ssh/authorized_keys
chmod 700 /home/cam/.ssh
settings=/home/cam/.config/lodestone/settings.json
[ -e "$settings" ] || echo "{\"device_name\": \"$NAME\", \"analog_gain\": $GAIN, \"mount_yaw\": $YAW}" > "$settings"
echo "$NAME" > /etc/machine-id # stands in for the hardware's serial number
chown -R cam /home/cam
su cam -c 'cd; /lodestone serve --attach > page.log 2>&1' &
exec /usr/sbin/sshd -D -e
