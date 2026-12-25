"""Gives a Windows program a larger stack: stack.py PROGRAM. Only for the trial."""
import struct, sys
data = bytearray(open(sys.argv[1], "rb").read())
header = struct.unpack_from("<I", data, 0x3C)[0] + 24
assert struct.unpack_from("<H", data, header)[0] == 0x20B
print("stack before", struct.unpack_from("<Q", data, header + 72)[0])
struct.pack_into("<Q", data, header + 72, 16 << 20)
with open(sys.argv[1], "r+b") as program:
    program.write(data)
