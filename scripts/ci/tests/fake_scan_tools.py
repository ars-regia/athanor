#!/usr/bin/env python3
"""Offline stand-in for grype, cosign and skopeo in test_image_vulnerabilities.py, linked under
the tool's name on PATH. It answers from the JSON file named by FAKE_SCAN:
  tags        {"registry/repo:tag": digest}, a tag that is absent answers "manifest unknown"
  attested    {"registry/repo@digest": [in-toto statement, ...]}, none fails the verification
  keys        names of the public keys that verify an image
  advisories  {"fedora:45": {"package name": match without its artifact}}
  errors      ["text", ...]  any call whose arguments contain the text fails
grype matches a package by name, and an RPM only when its purl names the distribution asked for,
as the real one does. Every call is appended to FAKE_SCAN.log."""

import base64
import json
import os
import pathlib
import sys


def option(args, name):
    return args[args.index(name) + 1]


def grype(fx, args):
    if args[:2] == ["db", "update"]:
        return
    distro = option(args, "--distro")
    known = fx["advisories"].get(distro, {})
    if args[:2] == ["db", "search"]:
        # The real one prints an empty list when the limit is reached.
        unlimited = option(args, "--limit") == "0"
        print(
            json.dumps([n for n in known if unlimited and n == option(args, "--pkg")])
        )
        return
    sbom = json.loads(pathlib.Path(args[0].removeprefix("sbom:")).read_text())
    found = []
    for package in sbom["packages"]:
        purl = package["externalRefs"][0]["referenceLocator"]
        rpm = purl.startswith("pkg:rpm/")
        if rpm and not (
            purl.startswith("pkg:rpm/fedora/")
            and f"distro={distro.replace(':', '-')}" in purl
        ):
            continue
        for match in known.get(package["name"], []):
            artifact = {"id": package["SPDXID"].removeprefix("SPDXRef-")}
            found.append({**match, "artifact": artifact})
    print(json.dumps({"matches": found}))


def cosign(fx, args):
    if args[0] == "verify":
        if pathlib.Path(option(args, "--key")).name not in fx["keys"]:
            sys.exit("fake cosign: no matching signatures")
        return
    statements = fx["attested"].get(args[-1])
    if not statements:
        sys.exit("fake cosign: no matching attestations")
    for statement in statements:
        payload = base64.b64encode(json.dumps(statement).encode()).decode()
        print(json.dumps({"payload": payload}))


def skopeo(fx, args):
    ref = args[-1].removeprefix("docker://")
    if ref not in fx["tags"]:
        sys.exit(f"reading manifest {ref}: manifest unknown")
    print(fx["tags"][ref])


def main(name, args):
    path = os.environ["FAKE_SCAN"]
    fx = json.loads(pathlib.Path(path).read_text())
    line = " ".join([name, *args])
    with open(f"{path}.log", "a") as log:
        print(line, file=log)
    for text in fx["errors"]:
        if text in line:
            sys.exit(f"fake {name}: transport failure for {text}")
    {"grype": grype, "cosign": cosign, "skopeo": skopeo}[name](fx, args)


if __name__ == "__main__":
    main(pathlib.Path(sys.argv[0]).name, sys.argv[1:])
