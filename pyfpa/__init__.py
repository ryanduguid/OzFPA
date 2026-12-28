"""Load the public API on first use so CLI help needs no data libraries."""

from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    from pyfpa._api import *  # noqa: F403 - mirror the explicit public API
    from pyfpa._api import __all__ as __all__

_SUBMODULES = {
    "analysis", "au", "backtest", "cash13", "config", "excel", "io",
    "memory", "models", "portfolio", "research",
}


def __getattr__(name: str) -> Any:
    import pyfpa._api as api

    if name in _SUBMODULES:
        return globals()[name]
    if name == "__all__" or name in api.__all__:
        value = getattr(api, name)
        globals()[name] = value
        return value
    raise AttributeError(f"module {__name__!r} has no attribute {name!r}")


def __dir__() -> list[str]:
    from pyfpa._api import __all__ as exports

    return sorted({*globals(), *exports, *_SUBMODULES})
