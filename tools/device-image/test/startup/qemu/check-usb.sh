# The other end of the pretend cable is an ordinary USB network adapter. Checks that it gets an
# address and no router, then puts it by itself, like a computer, and opens the camera's page there.
say() { echo "USB network: $1" > /dev/console; exit; }
n=0
until end=$(ip -o -4 address | sed -n 's/^[0-9]*: \([^ ]*\) .* 10\.12\.194\.\([2-9]\|1[0-4]\)\/.*/\1/p') && [ -n "$end" ]; do
    n=$((n + 1))
    [ $n -lt 45 ] || { ip address > /dev/console; journalctl -b -u usb-network --no-pager > /dev/console; say "no address"; }
    sleep 2
done
[ "$(basename "$(readlink "/sys/class/net/$end/device/driver")")" = cdc_ether ] || say "$end isn't the USB adapter"
! ip route show default dev "$end" | grep -q . || say "it wants to be the router"
ip netns add computer
ip link set "$end" netns computer
ip netns exec computer ip address add 10.12.194.9/28 dev "$end"
ip netns exec computer ip link set "$end" up
n=0
until ip netns exec computer curl -fsS -m 10 http://10.12.194.1:5800/api/pipeline > /dev/null; do
    n=$((n + 1))
    [ $n -lt 30 ] || say "no page"
    sleep 3
done
say works
