"""Load the public API on first use so CLI help needs no data libraries."""

import sys
from typing import Any

_SUBMODULES = {
    "analysis", "au", "backtest", "cash13", "config", "excel", "io",
    "memory", "models", "portfolio", "research",
}


def __getattr__(name: str) -> Any:
    import pyfpa._api as api

    if name in _SUBMODULES:
        return sys.modules[f"{__name__}.{name}"]
    if name == "__all__" or name in api.__all__:
        return getattr(api, name)
    raise AttributeError(f"module {__name__!r} has no attribute {name!r}")


def __dir__() -> list[str]:
    from pyfpa._api import __all__ as exports

    return sorted({*globals(), *exports, *_SUBMODULES})
