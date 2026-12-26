import copy
import json
from pathlib import Path

import pytest
import tomlkit

from anywork_harbor.pricing import PricingTable
from anywork_harbor.render_profile import (
    freeze_selection_references,
    load_profile,
    main,
    render_profile,
)

PROFILE = Path(__file__).resolve().parents[1] / "profiles/fixture.toml"


@pytest.mark.parametrize(
    "policy",
    [
        None,
        {"kind": "unknown"},
        {"kind": "noCharge"},
        {"kind": "metered", "tariff": {"kind": "standard"}},
        {"kind": "metered", "tariff": {"kind": "unknown"}},
        {
            "kind": "metered",
            "tariff": {
                "kind": "custom",
                "value": {
                    "pricing": {
                        "kind": "rates",
                        "currency": "USD",
                        "tiers": [
                            {
                                "inputFrom": 0,
                                "outputFrom": 0,
                                "inputPerMtok": "0.1234567890123456789012345678",
                                "outputPerMtok": "0.5",
                            }
                        ],
                    },
                    "source": {
                        "kind": "accountContract",
                        "reference": "synthetic-contract",
                        "verifiedAt": 1,
                    },
                },
            },
        },
        {"kind": "subscription", "overage": {"kind": "included"}},
        {"kind": "subscription", "overage": {"kind": "unknown"}},
        {"kind": "subscription", "overage": {"kind": "metered", "value": {"kind": "standard"}}},
    ],
)
def test_current_billing_policy_is_preserved_without_materializing_inference(tmp_path, policy):
    config = load_profile(PROFILE)
    account = config["models"]["accounts"]["fixture"]
    account.pop("billing_policy")
    if policy is not None:
        account["billing_policy"] = policy
    path = tmp_path / "config.toml"
    path.write_text(tomlkit.dumps(config))
    original = copy.deepcopy(config)
    for variant in "BCD":
        rendered = render_profile(
            load_profile(path), variant, "fixture", "vendor/harbor-fixture", "high"
        )
        assert rendered["schema_version"] == 40
        assert rendered["models"]["accounts"]["fixture"] == account
        assert ("billing_policy" in rendered["models"]["accounts"]["fixture"]) == (
            policy is not None
        )
    assert config == original


@pytest.mark.parametrize("version", [33, 36, 39, 41, 40.0, "40"])
def test_profile_rejects_old_future_and_noninteger_schema(tmp_path, version):
    config = load_profile(PROFILE)
    config["schema_version"] = version
    path = tmp_path / "config.toml"
    path.write_text(tomlkit.dumps(config))
    with pytest.raises(ValueError, match="schema_version=40"):
        load_profile(path)
    with pytest.raises(ValueError, match="schema_version=40"):
        render_profile(config, "B", "fixture", "vendor/harbor-fixture", None)


@pytest.mark.parametrize(
    "policy",
    [
        {"kind": "subscription"},
        {"kind": "metered"},
        {"kind": "metered", "tariff": {"kind": "custom"}},
        {"kind": "subscription", "overage": {"kind": "metered"}},
        {"kind": "subscription", "overage": {"kind": "free"}},
    ],
)
def test_profile_rejects_malformed_billing_policy(tmp_path, policy):
    config = load_profile(PROFILE)
    config["models"]["accounts"]["fixture"]["billing_policy"] = policy
    path = tmp_path / "config.toml"
    path.write_text(tomlkit.dumps(config))
    with pytest.raises(ValueError, match="billing_policy"):
        load_profile(path)


def test_profile_rejects_legacy_account_and_model_fields(tmp_path):
    config = load_profile(PROFILE)
    account = config["models"]["accounts"]["fixture"]
    account["billing_kind"] = "noCharge"
    path = tmp_path / "config.toml"
    path.write_text(tomlkit.dumps(config))
    with pytest.raises(ValueError, match="billing_kind"):
        load_profile(path)
    del account["billing_kind"]
    account["catalog"]["models"] = [{"model_id": "vendor/harbor-fixture"}]
    path.write_text(tomlkit.dumps(config))
    with pytest.raises(ValueError, match="非空型号表"):
        load_profile(path)


def test_render_cli_writes_current_manual_model(tmp_path):
    output = tmp_path / "rendered.toml"
    assert (
        main(
            [
                "--base-config",
                str(PROFILE),
                "--variant",
                "B",
                "--account",
                "fixture",
                "--model",
                "vendor/harbor-fixture",
                "--output",
                str(output),
            ]
        )
        == 0
    )
    rendered = load_profile(output)
    model = rendered["models"]["accounts"]["fixture"]["catalog"]["models"]["vendor/harbor-fixture"]
    assert model["manual"] is True
    assert model["default_connection_mode"] == "http"
    assert rendered["models"]["accounts"]["fixture"]["billing_policy"] == {"kind": "noCharge"}
    with pytest.raises(FileExistsError):
        main(
            [
                "--base-config",
                str(PROFILE),
                "--variant",
                "B",
                "--account",
                "fixture",
                "--model",
                "vendor/harbor-fixture",
                "--output",
                str(output),
            ]
        )


def test_selection_uses_exact_reference_and_keeps_description_and_private_pricing():
    config = load_profile(PROFILE)
    models = config["models"]["accounts"]["fixture"]["catalog"]["models"]
    template = models.pop("vendor/harbor-fixture")
    for slug in (
        "gpt-6.3-astra",
        "deepseek-flash",
        "deepseek-flash-vendor",
        "other/deepseek-flash",
    ):
        models[slug] = copy.deepcopy(template)
    models["gpt-6.3-astra"]["description"] = "Existing account description"
    original = copy.deepcopy(config)
    freeze_selection_references(config, PricingTable.from_file())
    astra, flash, suffix, alias = models.values()
    assert astra["description"] == "Existing account description"
    assert astra["reference_usd_per_mtok"]["input"] == "8"
    assert astra["reference_usd_per_mtok"]["output"] == "40"
    assert flash["description"].strip()
    assert flash["reference_usd_per_mtok"]["cacheRead"] == "0.006"
    assert all(model["pricing"] == template["pricing"] for model in models.values())
    original_models = original["models"]["accounts"]["fixture"]["catalog"]["models"]
    assert [suffix, alias] == list(original_models.values())[2:]


def test_summary_is_independent_of_custom_rates_and_missing_price_stays_unknown(tmp_path):
    config = load_profile(PROFILE)
    models = config["models"]["accounts"]["fixture"]["catalog"]["models"]
    model = models["deepseek-flash"] = models.pop("vendor/harbor-fixture")
    source = {
        "schemaVersion": 1,
        "version": "test",
        "currency": "USD",
        "unit": "per_1m_tokens",
        "models": [],
    }
    path = tmp_path / "test.json"
    path.write_text(json.dumps(source))
    freeze_selection_references(config, PricingTable.from_file(path))
    assert model["description"]
    assert "reference_usd_per_mtok" not in model
    source["models"].append(
        {
            "match": "deepseek-flash",
            "input": "0",
            "output": "0",
            "cachedInput": "0",
            "cacheWrite": "0",
        }
    )
    path.write_text(json.dumps(source))
    freeze_selection_references(config, PricingTable.from_file(path))
    assert set(model["reference_usd_per_mtok"].values()) == {"0"}
    source["models"][0]["input"] = "-1"
    path.write_text(json.dumps(source))
    with pytest.raises(ValueError, match="不能为负"):
        PricingTable.from_file(path)


@pytest.mark.parametrize("entry", ["alias", {"manual": False}, {"pricing": {"kind": "unknown"}}])
def test_frozen_catalog_requires_a_manual_entry_for_each_id(entry):
    config = load_profile(PROFILE)
    config["models"]["accounts"]["fixture"]["catalog"]["models"]["extra"] = entry
    with pytest.raises(ValueError, match="manual = true"):
        render_profile(config, "B", "fixture", "vendor/harbor-fixture", None)
