# SPDX-License-Identifier: MIT OR Apache-2.0
"""Build a deterministic VSIX archive for the replen-vscode extension.

The archive follows the VS Code VSIX layout: extension.vsixmanifest,
[Content_Types].xml, and extension/ payload files. It needs only Python 3
stdlib so a release job can package without npm network access.
"""

from __future__ import annotations

import argparse
import json
import zipfile
from pathlib import Path

EXTENSION = Path(__file__).resolve().parents[1]
REPO_ROOT = EXTENSION.parents[1]
FIXED_TIME = (2026, 1, 1, 0, 0, 0)


def manifest_xml(pkg: dict) -> str:
    publisher = str(pkg["publisher"])
    name = str(pkg["name"])
    version = str(pkg["version"])
    display = str(pkg["displayName"])
    description = str(pkg["description"])
    return (
        '<?xml version="1.0" encoding="utf-8"?>\n'
        '<PackageManifest Version="2.0.0" xmlns="http://schemas.microsoft.com/developer/vsx-schema/2011">\n'
        "  <Metadata>\n"
        '    <Identity Language="en-US" Id="'
        + name
        + '" Version="'
        + version
        + '" Publisher="'
        + publisher
        + '" />\n'
        "    <DisplayName>" + display + "</DisplayName>\n"
        '    <Description xml:space="preserve">' + description + "</Description>\n"
        "    <Tags>replen,agent,ai</Tags>\n"
        "    <Categories>Programming Languages,Other</Categories>\n"
        "    <GalleryFlags>Public</GalleryFlags>\n"
        "    <Properties>\n"
        '      <Property Id="Microsoft.VisualStudio.Code.Engine" Value="'
        + str(pkg["engines"]["vscode"])
        + '" />\n'
        '      <Property Id="Microsoft.VisualStudio.Code.ExtensionDependencies" Value="" />\n'
        '      <Property Id="Microsoft.VisualStudio.Code.ExtensionPack" Value="" />\n'
        '      <Property Id="Microsoft.VisualStudio.Code.ExtensionKind" Value="workspace" />\n'
        "    </Properties>\n"
        "  </Metadata>\n"
        "  <Installation>\n"
        '    <InstallationTarget Id="Microsoft.VisualStudio.Code" />\n'
        "  </Installation>\n"
        "  <Dependencies />\n"
        "  <Assets>\n"
        '    <Asset Type="Microsoft.VisualStudio.Code.Manifest" Path="extension/package.json" Addressable="true" />\n'
        "  </Assets>\n"
        "</PackageManifest>\n"
    )


CONTENT_TYPES = (
    '<?xml version="1.0" encoding="utf-8"?>\n'
    '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">\n'
    '  <Default Extension="vsixmanifest" ContentType="text/xml" />\n'
    '  <Default Extension="json" ContentType="application/json" />\n'
    '  <Default Extension="js" ContentType="application/javascript" />\n'
    '  <Default Extension="md" ContentType="text/markdown" />\n'
    '  <Default Extension="txt" ContentType="text/plain" />\n'
    "</Types>\n"
)


def add(zf: zipfile.ZipFile, name: str, data: bytes) -> None:
    info = zipfile.ZipInfo(name, date_time=FIXED_TIME)
    info.compress_type = zipfile.ZIP_DEFLATED
    info.external_attr = 0o644 << 16
    zf.writestr(info, data)


def package(output: Path) -> Path:
    pkg = json.loads((EXTENSION / "package.json").read_text(encoding="utf-8"))
    output.parent.mkdir(parents=True, exist_ok=True)
    files: list[tuple[str, Path]] = [
        ("extension/package.json", EXTENSION / "package.json"),
        ("extension/README.md", EXTENSION / "README.md"),
    ]
    for source in sorted((EXTENSION / "src").glob("*.js")):
        files.append(("extension/src/" + source.name, source))
    for license_name in ("LICENSE-MIT", "LICENSE-APACHE"):
        license_path = REPO_ROOT / license_name
        if license_path.is_file():
            files.append(("extension/" + license_name, license_path))
    with zipfile.ZipFile(output, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        add(zf, "[Content_Types].xml", CONTENT_TYPES.encode("utf-8"))
        add(zf, "extension.vsixmanifest", manifest_xml(pkg).encode("utf-8"))
        for name, source in files:
            add(zf, name, source.read_bytes())
    return output


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", default="")
    args = parser.parse_args()
    pkg = json.loads((EXTENSION / "package.json").read_text(encoding="utf-8"))
    default_out = EXTENSION / "dist" / (pkg["name"] + "-" + pkg["version"] + ".vsix")
    output = Path(args.out).resolve() if args.out else default_out
    built = package(output)
    print(built)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
