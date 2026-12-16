import json, os, pathlib, sys
pathlib.Path(sys.argv[1]).write_text(json.dumps({
    key: os.environ.get(key) for key in ("GDK_DEBUG", "ADW_DISABLE_PORTAL")
}, sort_keys=True))
