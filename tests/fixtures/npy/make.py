# Writes .npy/.npz files from the published format description, without
# NumPy: struct packs the values (half floats included), zipfile the archive.
import struct, zipfile, json, io, sys
out = sys.argv[1]  # tests/fixtures/npy

def npy(descr, shape, data, fortran=False, version=1):
    header = "{'descr': %s, 'fortran_order': %s, 'shape': %s, }" % (descr, fortran, shape)
    size = 2 if version == 1 else 4
    header = header.encode('utf-8')
    total = 8 + size + len(header) + 1
    header += b' ' * ((64 - total % 64) % 64) + b'\n'
    return b'\x93NUMPY' + bytes([version, 0]) + len(header).to_bytes(size, 'little') + header + data

arrays = {}
for order, tag in (('<', 'le'), ('>', 'be')):
    for code, fmt, values in (
        ('b1', '?', [True, False]),
        ('i1', 'b', [-128, 127]), ('i2', 'h', [-32768, 258]), ('i4', 'i', [-2**31, 16909060]),
        ('i8', 'q', [-2**63, 2**53 + 1]),
        ('u1', 'B', [0, 255]), ('u2', 'H', [1, 65535]), ('u4', 'I', [1, 2**32 - 1]),
        ('u8', 'Q', [1, 2**64 - 1]),
        ('f2', 'e', [0.1, -2.5]), ('f4', 'f', [0.1, 3.0]), ('f8', 'd', [0.1, -1e300]),
    ):
        arrays['%s_%s' % (code, tag)] = npy("'%s%s'" % (order if code[1:] != '1' else '|', code), '(2,)', struct.pack(order + '2' + fmt, *values))
    arrays['c8_' + tag] = npy("'%sc8'" % order, '(2,)', struct.pack(order + '4f', 1.5, -2.0, 0.0, 0.1))
    arrays['c16_' + tag] = npy("'%sc16'" % order, '(1,)', struct.pack(order + '2d', -0.5, 1e22))
    enc = 'utf-32-le' if order == '<' else 'utf-32-be'
    arrays['U3_' + tag] = npy("'%sU3'" % order, '(2,)', ('h\u00e9\x00' + '\U0001F600ab').encode(enc))
arrays['S4'] = npy("'|S4'", '(2,)', b'ab\x00\x00wxyz')
arrays['nonfinite'] = npy("'<f8'", '(3,)', struct.pack('<3d', float('nan'), float('inf'), float('-inf')))
arrays['scalar'] = npy("'<i4'", '()', struct.pack('<i', 7))
arrays['c_order'] = npy("'<i2'", '(2, 3)', struct.pack('<6h', 1, 2, 3, 4, 5, 6))
arrays['fortran'] = npy("'<i2'", '(2, 3)', struct.pack('<6h', 1, 4, 2, 5, 3, 6), fortran=True)
arrays['cube_f'] = npy("'|u1'", '(2, 2, 2)', bytes([1, 5, 3, 7, 2, 6, 4, 8]), fortran=True)
arrays['record'] = npy(
    "[('name', '|S5'), ('', '|V3'), ('pos', [('x', '<f4'), ('y', '>i2')]), (('Title', 'w'), '<f8', (2,))]",
    '(2,)',
    b''.join(n + b'\0' * 3 + struct.pack('<f', x) + struct.pack('>h', y) + struct.pack('<2d', *w)
             for n, x, y, w in ((b'ann\0\0', 0.5, -3, (1.0, 2.0)), (b'b,"c"', 2.25, 4, (-1.5, 0.0)))),
    version=2)
arrays['utf8_name'] = npy("[('température', '<i4')]", '(1,)', struct.pack('<i', 21), version=3)
arrays['empty'] = npy("'<f8'", '(0, 3)', b'')

with zipfile.ZipFile(out + '/types.npz', 'w') as z:
    for name, data in arrays.items():
        info = zipfile.ZipInfo(name + '.npy', (2000, 1, 1, 0, 0, 0))
        info.compress_type = zipfile.ZIP_DEFLATED if len(name) % 2 else zipfile.ZIP_STORED
        z.writestr(info, data)
for name in ('record', 'fortran', 'c_order'):
    open('%s/%s.npy' % (out, name), 'wb').write(arrays[name])
