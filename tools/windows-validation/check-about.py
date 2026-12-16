"""Run with Python 3 to check the WinUI About page against source on any host."""

from pathlib import Path
import re
import unittest
import xml.etree.ElementTree as ET


ROOT = Path(__file__).resolve().parents[2]
WINUI = "clients/CyberSpine.WinUI/"
XAML_NAME = "{http://schemas.microsoft.com/winfx/2006/xaml}Name"
TEXT_BLOCK = "{http://schemas.microsoft.com/winfx/2006/xaml/presentation}TextBlock"


def source(path):
    return (ROOT / path).read_text(encoding="utf-8-sig")


class AboutPageTests(unittest.TestCase):
    def setUp(self):
        window = ET.fromstring(source(WINUI + "MainWindow.xaml"))
        self.page = next(node for node in window.iter() if node.get(XAML_NAME) == "AboutPage")
        self.text_blocks = self.page.findall(TEXT_BLOCK)
        self.labels = [node.get("Text") for node in self.text_blocks if "Text" in node.attrib]

    def test_client_version_and_version_file_use_winui_assembly(self):
        self.assertIn("ClientVersion", [node.get(XAML_NAME) for node in self.text_blocks])
        diagnostics = source(WINUI + "MainWindow.Diagnostics.cs")
        self.assertIn("var version = typeof(MainWindow).Assembly.GetName().Version", diagnostics)
        self.assertIn('ClientVersion.Text = $"客户端版本：{version ', diagnostics)

        project = ET.fromstring(source(WINUI + "CyberSpine.WinUI.csproj"))
        self.assertEqual(project.findtext("./PropertyGroup/AssemblyVersion"), "$(ApplicationVersion)")
        self.assertEqual(project.findtext("./PropertyGroup/Version"), "$(CyberSpineCargoVersion)")
        self.assertIn("../../Cargo.toml", project.findtext("./PropertyGroup/CyberSpineCargoManifest"))
        self.assertIn(
            "ReadAllText('$(CyberSpineCargoManifest)')",
            project.findtext("./PropertyGroup/CyberSpineCargoVersionLine"),
        )
        self.assertIn(
            "'$(CyberSpineCargoVersionLine)'", project.findtext("./PropertyGroup/CyberSpineCargoVersion")
        )
        versions = {
            node.get("Condition"): node.text
            for node in project.findall("./PropertyGroup/ApplicationVersion")
        }
        self.assertEqual(versions["!$(Version.Contains('+'))"], "$(Version).0")
        self.assertEqual(versions["$(Version.Contains('+'))"], "$(Version.Replace('+', '.'))")

        packaging = source("tools/Package-CyberSpine.ps1")
        assembly = project.findtext("./PropertyGroup/AssemblyName")
        self.assertIn(f"$assembly = Join-Path $Directory 'runtime/{assembly}.dll'", packaging)
        self.assertIn("[Reflection.AssemblyName]::GetAssemblyName($assembly).Version.ToString(4)", packaging)
        self.assertRegex(
            packaging,
            r'\$productVersion = Get-ClientVersion \$stage\s+Set-Content[^\n]+VERSION\.txt'
            r'[^\n]+\n[^\n]+"version=\$productVersion"',
        )

    def test_license_matches_workspace_dual_license(self):
        manifest = source("Cargo.toml")
        self.assertIn('license = "AGPL-3.0-only OR LicenseRef-Commercial"', manifest)
        self.assertIn("许可证：AGPL-3.0 或商业许可", self.labels)

    def test_default_data_location_matches_windows_launcher(self):
        launcher = source("crates/cyberspine-app/src/launcher.rs")
        self.assertIn("resident_args(&sid, args, prepare_default_dirs)", launcher)
        self.assertIn("let root = app_data_root()?;", launcher)
        self.assertIn("let root = app_data_path().map_err", launcher)
        self.assertIn("cyberspine_ipc::windows::desktop_data_path()", launcher)
        discovery = source("crates/cyberspine-ipc/src/windows/discovery.rs")
        self.assertIn("SHGetKnownFolderPath(&FOLDERID_LocalAppData,", discovery)
        path = re.search(r'Ok\(local_app_data\(\)\?\.join\("([^"]+)"\)\)', discovery)
        self.assertIsNotNone(path)
        self.assertIn(f"默认数据目录：%LOCALAPPDATA%\\{path[1]}", self.labels)


if __name__ == "__main__":
    unittest.main(verbosity=2)
