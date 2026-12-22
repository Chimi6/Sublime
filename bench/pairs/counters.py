"""The user-space instructions and cycles of a command, its threads
included, from the processor's counters (perf_event_open), for a
machine without the `perf` tool. Run by hand:

    python3 bench/pairs/counters.py <cpu> <command...>

Runs the command pinned to <cpu> (its output thrown away) and prints
`instructions <n> G  cycles <n> G`. Instructions do not move with the
machine's load; cycles move a little (a busy sibling thread shares the
core), wall time a lot. Needs `kernel.perf_event_paranoid` at 2 or less.
"""
import ctypes
import os
import struct
import sys

PERF_EVENT_OPEN = 298  # x86-64
HARDWARE_CYCLES = 0
HARDWARE_INSTRUCTIONS = 1


def attributes(config):
    # disabled, inherit, exclude_kernel, exclude_hv, enable_on_exec
    flags = (1 << 0) | (1 << 1) | (1 << 5) | (1 << 6) | (1 << 12)
    body = struct.pack('<IIQQQQQIIQQQQIiQIHH', 0, 112, config, 0, 0, 0, flags,
                       0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0)
    return ctypes.create_string_buffer(body, 112)


def main():
    cpu = int(sys.argv[1])
    command = sys.argv[2:]
    libc = ctypes.CDLL(None, use_errno=True)
    read_end, write_end = os.pipe()
    child = os.fork()
    if child == 0:
        os.sched_setaffinity(0, {cpu})
        os.close(write_end)
        os.read(read_end, 1)
        nothing = os.open('/dev/null', os.O_WRONLY)
        os.dup2(nothing, 1)
        os.dup2(nothing, 2)
        os.execvp(command[0], command)
    os.close(read_end)
    counters = []
    for config in (HARDWARE_INSTRUCTIONS, HARDWARE_CYCLES):
        descriptor = libc.syscall(PERF_EVENT_OPEN, attributes(config), child, -1, -1, 0)
        if descriptor < 0:
            print('perf_event_open failed', ctypes.get_errno())
            os.kill(child, 9)
            sys.exit(1)
        counters.append(descriptor)
    os.write(write_end, b'x')
    os.waitpid(child, 0)
    instructions, cycles = (struct.unpack('<Q', os.read(counter, 8))[0] for counter in counters)
    print(f'instructions {instructions / 1e9:.3f} G  cycles {cycles / 1e9:.3f} G')


main()
