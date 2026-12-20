#!/usr/bin/env python3
"""Check README repository paths and, when requested, public web links."""

import argparse
from pathlib import Path
import re
from urllib.parse import unquote, urlsplit
from urllib.request import Request, urlopen


ROOT = Path(__file__).resolve().parents[1]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--online", action="store_true")
    args = parser.parse_args()
    readme = (ROOT / "README.md").read_text(encoding="utf-8")
    links = set(re.findall(r"\]\(([^\s)]+)\)", readme))
    for link in sorted(links):
        url = urlsplit(link)
        if url.scheme == "https":
            if args.online:
                request = Request(link, headers={"User-Agent": "YMStats-README-link-check"})
                with urlopen(request, timeout=20) as response:
                    if not 200 <= response.status < 300:
                        raise SystemExit(f"HTTP {response.status}: {link}")
                print(f"OK {link}")
            continue
        path = (ROOT / unquote(url.path)).resolve()
        if url.scheme or not path.is_relative_to(ROOT) or not path.exists():
            raise SystemExit(f"Broken README link: {link}")
        print(f"OK {link}")


if __name__ == "__main__":
    main()
