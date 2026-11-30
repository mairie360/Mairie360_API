#!/usr/bin/env python3
"""Write the OpenAPI document of one module of the API, for a ZAP scan of that module alone.

Usage: module_spec.py <spec URL> <modules.json> <module> <output file>

The single API documents every module in one contract. Scanning it whole makes ZAP hold the
requests and alerts of every module at once; security_test.sh scans the modules one after the
other instead, each from the contract narrowed to its paths. `tests/modules.json` says which
path prefixes belong to which module; a path goes to the module with the longest matching prefix
(`/api/v1/admin/elearning/...` is ELearning's, the rest of `/api/v1/admin/` is Core's).
"""
import json
import sys
import urllib.request


def owner(path, modules):
    """The module whose longest prefix matches `path` on a segment boundary, or None."""
    best, best_length = None, -1
    for module, prefixes in modules.items():
        for prefix in prefixes:
            matches = path == prefix or path.startswith(prefix.rstrip("/") + "/")
            if matches and len(prefix) > best_length:
                best, best_length = module, len(prefix)
    return best


def main():
    spec_url, modules_file, module, output = sys.argv[1:5]
    with open(modules_file, encoding="utf-8") as handle:
        modules = json.load(handle)
    if module not in modules:
        sys.exit(f"unknown module {module}: {', '.join(modules)}")
    with urllib.request.urlopen(spec_url, timeout=30) as response:
        spec = json.load(response)
    orphans = sorted(path for path in spec["paths"] if owner(path, modules) is None)
    if orphans:
        sys.exit(f"paths of no module in {modules_file}: {orphans}")
    spec["paths"] = {
        path: item for path, item in spec["paths"].items() if owner(path, modules) == module
    }
    if not spec["paths"]:
        sys.exit(f"module {module} has no path in the contract")
    with open(output, "w", encoding="utf-8") as handle:
        json.dump(spec, handle)
    print(f"{module}: {len(spec['paths'])} paths written to {output}")


if __name__ == "__main__":
    main()
