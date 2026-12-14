"""版本化参考单价表：按 Token 精确 Decimal 折算双端统一参考费用（USD）。"""

from __future__ import annotations

from dataclasses import dataclass
from decimal import Decimal, localcontext
from pathlib import Path

from .artifacts import decode_json, sha256
from .costs import decimal_text, decimal_value

MILLION = Decimal(1000000)
DEFAULT_PRICING_PATH = Path(__file__).with_name("reference-rates.json")
if not DEFAULT_PRICING_PATH.is_file():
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
    summary: str | None = None


class PricingTable:
    def __init__(self, version: str, rates: list[ModelRate]):
        self.version = version
        self._rates = rates
        self._exact = {rate.match: rate for rate in rates}
        if len({rate.match.lower() for rate in rates}) != len(rates):
            raise ValueError("参考单价表含重复型号")

    @classmethod
    def from_plan(cls, plan: dict) -> PricingTable | None:
        path = plan.get("pricingFile")
        return cls.from_file(
            Path(path) if path else None, expected_hash=plan.get("pricingFileSha256")
        )

    @classmethod
    def from_file(
        cls, path: Path | None = None, *, expected_hash: str | None = None
    ) -> PricingTable | None:
        target = path or DEFAULT_PRICING_PATH
        if not target.is_file():
            if path is not None:
                raise FileNotFoundError(f"参考单价表不存在：{target}")
            return None
        data = target.read_bytes()
        if expected_hash is not None and sha256(data) != expected_hash:
            raise ValueError("冻结的参考单价表已改变")
        payload = decode_json(data)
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
            if not isinstance(entry.get("match"), str) or not entry["match"].strip():
                raise ValueError("参考价缺少型号")
            summary = entry.get("summary")
            if summary is not None and (not isinstance(summary, str) or not summary.strip()):
                raise ValueError("模型简介必须是非空文本")
            amounts = {
                key: decimal_value(str(entry[key]))
                for key in ("input", "output", "cachedInput", "cacheWrite")
            }
            if any(value < 0 for value in amounts.values()):
                raise ValueError("参考单价不能为负")
            rates.append(
                ModelRate(
                    match=entry["match"].strip(),
                    summary=summary.strip() if summary else None,
                    input_per_1m=amounts["input"],
                    cached_input_per_1m=amounts["cachedInput"],
                    cache_write_per_1m=amounts["cacheWrite"],
                    output_per_1m=amounts["output"],
                )
            )
        return cls(version=version.strip(), rates=rates)

    def exact(self, model_id: str) -> ModelRate | None:
        """候选资料只认精确型号。供应商前缀和版本回退仅用于报告统计。"""
        return self._exact.get(model_id)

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
                if candidate == rate.match.lower():
                    return rate
                if candidate.startswith(rate.match.lower()):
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
