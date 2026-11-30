"""Free-space reserve shared by every download and import path."""
import shutil

from .services import ServiceError

GB = 1024 ** 3


def reserve_bytes(config):
    """Space that must stay free on a destination (engine.minimum_free_gb, default 100 GB)."""
    value = config.get('engine', {}).get('minimum_free_gb', 100)
    if type(value) not in (int, float) or not 0 <= value <= 100000:
        value = 100
    return int(value * GB)


def require_free(config, path, needed, what):
    """Raise a retryable, operator-readable error when ``path`` lacks ``needed`` bytes plus the reserve."""
    total = int(needed) + reserve_bytes(config)
    free = shutil.disk_usage(path).free
    if free < total:
        raise ServiceError(f'Not enough free space for {what}: about {total / GB:.0f} GB is needed '
                           f'({free / GB:.0f} GB free, {reserve_bytes(config) / GB:.0f} GB kept in reserve). '
                           'Free up space or lower engine.minimum_free_gb.')
