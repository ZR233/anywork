"""版本化参考单价表：按 Token 精确 Decimal 折算双端统一参考费用（USD）。"""

from __future__ import annotations

from dataclasses import dataclass
from decimal import Decimal, localcontext
from pathlib import Path

from .artifacts import read_json
from .costs import decimal_text, decimal_value

MILLION = Decimal(1000000)
DEFAULT_PRICING_PATH = (
    Path(__file__).resolve().parents[4] / "benchmarks/harbor/pricing/reference-rates.json"
)


@dataclass(frozen=True)
class ModelRate:
    match: str
    input_per_1m: Decimal
    cached_input_per_1m: Decimal
    cache_write_per_1m: Decimal
    output_per_1m: Decimal


class PricingTable:
    def __init__(self, version: str, rates: list[ModelRate]):
        self.version = version
        self._rates = rates

    @classmethod
    def from_file(cls, path: Path | None = None) -> PricingTable | None:
        target = path or DEFAULT_PRICING_PATH
        if not target.is_file():
            if path is not None:
                raise FileNotFoundError(f"参考单价表不存在：{target}")
            return None
        payload = read_json(target)
        if (
            payload.get("schemaVersion") != 1
            or payload.get("currency") != "USD"
            or payload.get("unit") != "per_1m_tokens"
        ):
            raise ValueError("参考单价表格式或单位不受支持")
        version = payload.get("version")
        if not isinstance(version, str) or not version.strip():
            raise ValueError("参考单价表缺少 version")
        rates: list[ModelRate] = []
        for entry in payload.get("models", []):
            rates.append(
                ModelRate(
                    match=str(entry["match"]).strip().lower(),
                    input_per_1m=decimal_value(str(entry["input"])),
                    cached_input_per_1m=decimal_value(str(entry["cachedInput"])),
                    cache_write_per_1m=decimal_value(str(entry["cacheWrite"])),
                    output_per_1m=decimal_value(str(entry["output"])),
                )
            )
        return cls(version=version.strip(), rates=rates)

    def lookup(self, model_id: str | None) -> ModelRate | None:
        if not isinstance(model_id, str) or not model_id.strip():
            return None
        normalized = model_id.strip().lower()
        candidates = [normalized]
        if "/" in normalized:
            candidates.append(normalized.split("/", 1)[1])
        best: ModelRate | None = None
        for candidate in candidates:
            for rate in self._rates:
                if candidate == rate.match:
                    return rate
                if candidate.startswith(rate.match):
                    boundary = candidate[len(rate.match)]
                    if boundary in ("-", ".", ":", "@") and (
                        best is None or len(rate.match) > len(best.match)
                    ):
                        best = rate
        return best

    def estimate_tokens_usd(
        self,
        model_id: str | None,
        *,
        input_tokens: int | None,
        output_tokens: int | None,
        cached_input_tokens: int | None = 0,
        cache_write_tokens: int | None = 0,
    ) -> str | None:
        rate = self.lookup(model_id)
        if rate is None or input_tokens is None or output_tokens is None:
            return None
        cached = 0 if cached_input_tokens is None else cached_input_tokens
        cache_write = 0 if cache_write_tokens is None else cache_write_tokens
        if (
            input_tokens < 0
            or output_tokens < 0
            or cached < 0
            or cache_write < 0
            or cached > input_tokens
        ):
            return None
        uncached_input = input_tokens - cached
        with localcontext() as context:
            context.prec = 34
            total = (
                Decimal(uncached_input) * rate.input_per_1m
                + Decimal(cached) * rate.cached_input_per_1m
                + Decimal(cache_write) * rate.cache_write_per_1m
                + Decimal(output_tokens) * rate.output_per_1m
            ) / MILLION
        return decimal_text(total)
