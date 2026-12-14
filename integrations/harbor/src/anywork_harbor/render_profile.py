"""从已有原生显式目录生成隔离评测配置，不猜测模型能力或价格。"""

import argparse
import copy
from pathlib import Path

import tomlkit

from .artifacts import validate_billing_policy
from .costs import decimal_text
from .pricing import PricingTable

CONFIG_SCHEMA_VERSION = 37


def load_profile(path: Path) -> dict:
    config = tomlkit.parse(path.read_text()).unwrap()
    validate_profile(config)
    return config


def validate_profile(config: dict) -> None:
    if (
        type(config.get("schema_version")) is not int
        or config["schema_version"] != CONFIG_SCHEMA_VERSION
    ):
        raise ValueError(f"评测仅接受当前原生配置 schema_version={CONFIG_SCHEMA_VERSION}")
    accounts = config["models"]["accounts"]
    if not accounts:
        raise ValueError("必须提供原生账号")
    for account in accounts.values():
        if "billing_kind" in account:
            raise ValueError("当前账号使用 billing_policy，不接受 billing_kind")
        if "billing_policy" in account:
            validate_billing_policy(account["billing_policy"])
        if account.get("authentication", "apiKey") != "apiKey":
            raise ValueError("评测不支持 OAuth 账号")
        if account.get("bearer_token") or account.get("http_headers"):
            raise ValueError("配置不能携带内联凭据或凭据头；使用 bearer_token_env")
        if account["catalog"]["source"] != "explicit":
            raise ValueError("评测要求冻结的显式模型目录")
        if not account["catalog"]["models"]:
            raise ValueError("显式模型目录不能为空")
        for model in account["catalog"]["models"]:
            if not isinstance(model.get("base", {}).get("slug"), str) or not model["base"]["slug"]:
                raise ValueError("当前显式模型必须包含 base.slug")


def freeze_selection_references(config: dict, pricing: PricingTable) -> None:
    """只修改即将冻结的副本。保留已有简介，账号实际费率不进入选模参考。"""
    descriptions = PricingTable.from_file()
    for account in config["models"]["accounts"].values():
        for model in account["catalog"]["models"]:
            base = model["base"]
            rate = pricing.exact(base["slug"])
            # A custom comparison table can omit summaries. Never fill its missing prices.
            if not (base.get("description") or "").strip():
                guide = (
                    rate
                    if rate and rate.summary
                    else descriptions and descriptions.exact(base["slug"])
                )
                if guide and guide.summary:
                    base["description"] = guide.summary
            if rate is None:
                continue
            model["reference_usd_per_mtok"] = {
                "input": decimal_text(rate.input_per_1m),
                "output": decimal_text(rate.output_per_1m),
                "cacheRead": decimal_text(rate.cached_input_per_1m),
                "cacheWrite": decimal_text(rate.cache_write_per_1m),
            }


def render_profile(
    config: dict, variant: str, account_id: str, model_id: str, effort: str | None
) -> dict:
    validate_profile(config)
    config = copy.deepcopy(config)
    account = config["models"]["accounts"].get(account_id)
    if account is None or model_id not in {m["base"]["slug"] for m in account["catalog"]["models"]}:
        raise ValueError("所选账号/模型不在冻结原生目录中")
    route = {"account_id": account_id, "model_id": model_id}
    if effort is not None:
        route["effort"] = effort
    if variant == "B":
        # 未列出的系统子角色继承完整 mode.auto 路由；所有已声明角色一并固定。
        config["models"]["routes"] = {
            key: dict(route) for key in config["models"].get("routes", {})
        }
        config["mode_model_routes"] = {"mode.auto": dict(route)}
    elif variant not in ("C", "D"):
        raise ValueError("原生评测组只能是 B/C/D")
    config.setdefault("delegation", {})["mode"] = "profile" if variant == "B" else "automatic"
    config.setdefault("runtime", {}).setdefault("tool_capabilities", {})["mcp"] = False
    config.setdefault("web_search", {})["mode"] = "disabled"
    config["deepseek_web_search"] = {"enabled": False, "fetch_enabled": False}
    config.setdefault("skills", {})["auto_learn"] = False
    return config


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base-config", type=Path, required=True)
    parser.add_argument("--variant", choices=["B", "C", "D"], required=True)
    parser.add_argument("--account", required=True)
    parser.add_argument("--model", required=True)
    parser.add_argument("--effort")
    parser.add_argument("--pricing-file", type=Path, help="自动分发使用的参考价表与选模简介")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args(argv)
    config = render_profile(
        load_profile(args.base_config), args.variant, args.account, args.model, args.effort
    )
    if config["delegation"]["mode"] == "automatic" and (
        pricing := PricingTable.from_file(args.pricing_file)
    ):
        freeze_selection_references(config, pricing)
    with args.output.open("x") as output:
        output.write(tomlkit.dumps(config))
    return 0
