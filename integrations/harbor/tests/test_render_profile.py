import copy
from pathlib import Path

import pytest
import tomlkit

from anywork_harbor.render_profile import load_profile, main, render_profile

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
        assert rendered["schema_version"] == 37
        assert rendered["models"]["accounts"]["fixture"] == account
        assert ("billing_policy" in rendered["models"]["accounts"]["fixture"]) == (
            policy is not None
        )
    assert config == original


@pytest.mark.parametrize("version", [33, 36, 38, 37.0, "37"])
def test_profile_rejects_old_future_and_noninteger_schema(tmp_path, version):
    config = load_profile(PROFILE)
    config["schema_version"] = version
    path = tmp_path / "config.toml"
    path.write_text(tomlkit.dumps(config))
    with pytest.raises(ValueError, match="schema_version=37"):
        load_profile(path)
    with pytest.raises(ValueError, match="schema_version=37"):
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
    with pytest.raises(ValueError, match="base.slug"):
        load_profile(path)


def test_render_cli_writes_v36_current_model_definition(tmp_path):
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
    model = rendered["models"]["accounts"]["fixture"]["catalog"]["models"][0]
    assert model["base"]["slug"] == "vendor/harbor-fixture"
    assert model["extra"]["binding"]["transport"]["default_connection_mode"] == "http"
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
