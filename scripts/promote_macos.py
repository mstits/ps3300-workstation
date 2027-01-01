"""Promote a staged Mac artifact without interpreting the destination as a parent."""
import ctypes
import os
from pathlib import Path
import sys


def promote(mode, src, dst):
    if mode == "package":
        # Like mv -f for a prior file. Refuse a directory and never follow
        # a link to a directory or place the candidate underneath it.
        if Path(dst).is_symlink():
            raise FileExistsError(f"Package destination is a link: {dst}")
        os.replace(src, dst)
        return
    if mode != "bundle":
        raise ValueError("Expected a bundle or package")
    # Darwin sys/stdio.h. Refuse an unexpected occupant or an unsupported
    # volume. Falling back to mv could nest the app inside a new directory.
    rename = ctypes.CDLL(None, use_errno=True).renamex_np
    rename.argtypes = [ctypes.c_char_p, ctypes.c_char_p, ctypes.c_uint]
    rename.restype = ctypes.c_int
    rename_excl = 0x00000004
    if rename(os.fsencode(src), os.fsencode(dst), rename_excl):
        code = ctypes.get_errno()
        raise OSError(code, os.strerror(code), dst)


if __name__ == "__main__":
    try:
        promote(*sys.argv[1:])
    except (AttributeError, OSError) as exc:
        sys.exit(f"Could not promote {sys.argv[-1]}: {exc}")
