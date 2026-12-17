"""Which servers a cloud connection trusts."""

from __future__ import annotations

import ssl
from functools import lru_cache

import certifi


@lru_cache(maxsize=1)
def tls() -> ssl.SSLContext:
    """The computer's own certificates, and certifi's for systems without
    any. With certifi alone, every cloud provider fails behind an antivirus or
    a company proxy that signs connections with a certificate it installed."""
    context = ssl.create_default_context()
    context.load_verify_locations(certifi.where())
    return context
