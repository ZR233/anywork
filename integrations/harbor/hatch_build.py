"""将同一份 canonical 协议打包到 wheel 和可独立重建的源码发行包。"""

from pathlib import Path

from hatchling.builders.hooks.plugin.interface import BuildHookInterface


class CustomBuildHook(BuildHookInterface):
    def initialize(self, version, build_data):
        root = Path(self.root)
        # Keep installed CLI runs on the same reference data as source checkouts.
        rates = Path("src/anywork_harbor/reference-rates.json")
        if not (root / rates).is_file():
            source = root / "../../benchmarks/harbor/pricing/reference-rates.json"
            destination = rates if self.target_name == "sdist" else rates.relative_to("src")
            build_data["force_include"][str(source.resolve())] = str(destination)
        for schema_version in ("v4", "v5"):
            packaged = root / "_anywork_run_export_schema" / schema_version
            canonical = root / "../../code/pl-studio-run-export/schemas/run-export" / schema_version
            source = packaged if packaged.is_dir() else canonical
            if not source.is_dir():
                raise FileNotFoundError(f"缺少原生 {schema_version} canonical schema")
            build_data["force_include"][str(source.resolve())] = f"_anywork_run_export_schema/{schema_version}"
