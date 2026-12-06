"""Fails if a Windows program needs a DLL that a fresh Windows install lacks.

    python scripts/check_imports.py target/release/rdm.exe target/release/rdm-host.exe

Reads each .exe's import table. The Visual C++ runtime (vcruntime*,
msvcp*) and the "Universal CRT" forwarders (api-ms-win-crt-*) are only on
PCs where some other program installed them, so rdm must not import them.
See .cargo/config.toml.
"""
import struct
import sys

NOT_ON_FRESH_WINDOWS = ("vcruntime", "msvcp", "api-ms-win-crt-", "ucrtbase")


def imports(path):
    d = open(path, "rb").read()
    pe = struct.unpack_from("<I", d, 0x3C)[0]
    if d[pe:pe + 4] != b"PE\0\0":
        raise ValueError(f"{path} is not a Windows program")
    nsec = struct.unpack_from("<H", d, pe + 6)[0]
    opt_size = struct.unpack_from("<H", d, pe + 20)[0]
    opt = pe + 24
    magic = struct.unpack_from("<H", d, opt)[0]
    data_dirs = opt + (112 if magic == 0x20B else 96)
    imp_rva = struct.unpack_from("<I", d, data_dirs + 8)[0]
    sections = []
    for i in range(nsec):
        vsize, va, raw_size, raw = struct.unpack_from("<IIII", d, opt + opt_size + 40 * i + 8)
        sections.append((va, max(vsize, raw_size), raw))

    def offset(rva):
        for va, size, raw in sections:
            if va <= rva < va + size:
                return rva - va + raw
        raise ValueError(f"address {rva:#x} is in no section")

    names, p = [], offset(imp_rva)
    while True:
        name_rva = struct.unpack_from("<I", d, p + 12)[0]
        if name_rva == 0:
            return sorted({n.lower() for n in names})
        o = offset(name_rva)
        names.append(d[o:d.index(b"\0", o)].decode("ascii"))
        p += 20


failed = False
for exe in sys.argv[1:]:
    bad = [n for n in imports(exe) if n.startswith(NOT_ON_FRESH_WINDOWS)]
    if bad:
        failed = True
        print(f"FAIL {exe} needs DLLs a fresh Windows lacks: {', '.join(bad)}")
    else:
        print(f"ok   {exe} needs only DLLs that ship with Windows")
sys.exit(1 if failed else 0)
