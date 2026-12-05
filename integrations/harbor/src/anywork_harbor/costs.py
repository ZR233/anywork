"""Run Export v4 金额的精确消费；不计价、不换汇、不跨费用维度回退。"""

import math
import re
from collections import defaultdict
from decimal import Decimal, localcontext

DECIMAL = re.compile(r"(?:0|-?(?:[1-9][0-9]*(?:\.[0-9]*[1-9])?|0\.[0-9]*[1-9]))\Z")
KINDS = ("standard", "actual")


def decimal_value(value: str) -> Decimal:
    if not isinstance(value, str) or not DECIMAL.fullmatch(value):
        raise ValueError("金额必须是规范 Decimal 字符串")
    return Decimal(value)


def decimal_text(value: Decimal) -> str:
    text = format(value, "f")
    return (text.rstrip("0").rstrip(".") if "." in text else text) if value else "0"


def sum_decimal(values) -> Decimal:
    values = [decimal_value(value) for value in values]
    # Decimal 的默认精度 28 不足以累加长金额；按输入的整数位、小数位和进位定精度。
    with localcontext() as context:
        context.prec = (
            max(1, max((v.adjusted() + 1 for v in values), default=1))
            + max((-v.as_tuple().exponent for v in values), default=0)
            + len(str(len(values)))
            + 1
        )
        return sum(values, Decimal(0))


def harbor_number(value: str | None) -> float | None:
    """固定 Harbor/ATIF 只接受 number；仅最终赋值转 float，原始精确值另行保留。"""
    if value is None:
        return None
    number = float(decimal_value(value))
    return number if math.isfinite(number) and (number != 0 or Decimal(value) == 0) else None


def assessment_usd(assessment: dict | None) -> str | None:
    value = (assessment or {}).get("value", {})
    if value.get("kind") == "zero" and value.get("currency") in (None, "USD"):
        return "0"
    if value.get("kind") == "known" and value["amount"]["currency"] == "USD":
        return decimal_text(decimal_value(value["amount"]["amount"]))
    return None


def _amounts(estimated, confirmed):
    currencies = sorted(set(estimated) | set(confirmed))
    return [
        {
            "currency": currency,
            "knownAmount": decimal_text(sum_decimal(estimated[currency] + confirmed[currency])),
            "estimatedAmount": decimal_text(sum_decimal(estimated[currency])),
            "confirmedAmount": decimal_text(sum_decimal(confirmed[currency])),
        }
        for currency in currencies
    ]


def summarize_costs(costs: dict | None) -> dict:
    result = {}
    for kind in KINDS:
        summary = (costs or {}).get(kind)
        estimated, confirmed = defaultdict(list), defaultdict(list)
        if summary:
            for field, target in (("estimatedCosts", estimated), ("confirmedCosts", confirmed)):
                for money in summary[field]:
                    target[money["currency"]].append(money["amount"])
        amounts = _amounts(estimated, confirmed)
        usd = next((m["knownAmount"] for m in amounts if m["currency"] == "USD"), None)
        if usd is None and summary and summary["zeroCalls"] and not amounts:
            usd = "0"  # 显式零记录可以没有币种；空集合、缺维度和 Unknown 则不可以。
        complete = bool(
            summary
            and not summary["incomplete"]
            and not summary["unknownCalls"]
            and summary["knownCalls"] + summary["zeroCalls"] > 0
            and (amounts or summary["zeroCalls"])
        )
        cost = usd if complete and all(m["currency"] == "USD" for m in amounts) else None
        result[kind] = {
            "costUsd": cost,
            "knownCostUsd": usd,
            "amounts": amounts,
            "coverage": {key: summary[key] for key in ("knownCalls", "zeroCalls", "unknownCalls")}
            if summary
            else None,
            "completeness": {"complete": complete, "usdComplete": cost is not None},
            "nativeSummary": summary,
        }
    return result


def aggregate_costs(records: list[dict]) -> dict:
    result = {}
    for kind in KINDS:
        dimensions = [(record.get("costs") or {}).get(kind, {}) for record in records]
        estimated, confirmed = defaultdict(list), defaultdict(list)
        for dimension in dimensions:
            for amount in dimension.get("amounts", []):
                estimated[amount["currency"]].append(amount["estimatedAmount"])
                confirmed[amount["currency"]].append(amount["confirmedAmount"])
        known = [d["knownCostUsd"] for d in dimensions if d.get("knownCostUsd") is not None]
        complete = bool(dimensions) and all(d.get("costUsd") is not None for d in dimensions)
        result[kind] = {
            "costUsd": decimal_text(sum_decimal(d["costUsd"] for d in dimensions))
            if complete
            else None,
            "knownCostUsd": decimal_text(sum_decimal(known)) if known else None,
            "amounts": _amounts(estimated, confirmed),
            "coverage": {"trials": len(dimensions), "knownUsdTrials": len(known)},
            "completeness": {
                "usdComplete": complete,
                "unknownUsdTrials": sum(d.get("costUsd") is None for d in dimensions),
            },
        }
    return result
