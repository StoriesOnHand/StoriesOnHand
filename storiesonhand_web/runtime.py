"""Container entry point. Older Python Compose files omit the video flag."""
import os
from pathlib import Path
import json

from .state_bridge import DB, mode, preflight, require, routing


def create_app():
    os.environ.setdefault('STORIESONHAND_VIDEO_ONLY', '1')
    # Native preflight must also run with the image default set explicitly.
    if os.environ['STORIESONHAND_VIDEO_ONLY'] == '1' and mode() == 'native':
        root = Path(os.getenv('STORIESONHAND_DATA_DIR', '/data'))
        settings = Path(os.getenv('STORIESONHAND_CONFIG', '/config/settings.json'))
        routing(settings, root)
        if (root / DB).exists():
            if not settings.is_file():
                settings = root / 'settings.json'
            config = json.loads(settings.read_text(encoding='utf-8'))
            require(Path(config.get('data_dir', '/data')) == root)
            preflight(root, config)
            from .python_upgrade import upgrade_on_start
            upgrade_on_start(root, settings)
    from .app import create_app as launch
    return launch()
