param(
    [Parameter(Mandatory)]
    [string]$OutputDirectory
)

$ErrorActionPreference = 'Stop'
if (Test-Path -LiteralPath $OutputDirectory) {
    throw "Choose a new output directory: $OutputDirectory"
}

$utf8 = [Text.UTF8Encoding]::new($false)
$manifest = [Collections.Generic.List[object]]::new()
$codeLines = 0

function Write-Module([string]$RelativePath, [string]$Content) {
    $body = $Content.Replace([string][char]13, '').TrimEnd() + [char]10
    $path = Join-Path $OutputDirectory $RelativePath
    [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($path))
    [IO.File]::WriteAllText($path, $body, $utf8)
    $lines = $body.Split([char]10)
    $nonblank = @($lines | Where-Object { $_.Trim().Length -gt 0 }).Count
    $script:codeLines += $nonblank
    $manifest.Add([ordered]@{
        path = $RelativePath
        sha256 = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
        bytes = (Get-Item -LiteralPath $path).Length
        physical_lines = $lines.Length - 1
        nonblank_lines = $nonblank
    })
}

Write-Module 'opsperf/__init__.py' 'DATASET_VERSION = 1'
Write-Module 'opsperf/common.py' @'
def limit(value, low, high):
    return min(high, max(low, value))


def merge_counts(left, right):
    output = dict(left)
    for key, value in right.items():
        output[key] = output.get(key, 0) + value
    return output
'@

$regions = @('north', 'south', 'east', 'west')
$partition = 0
while ($codeLines -lt 50000) {
    $partition++
    $name = 'site_{0:d3}' -f $partition
    $region = $regions[($partition - 1) % $regions.Count]
    $capacity = 60 + ($partition * 17 % 140)
    $rate = 2 + ($partition % 7)
    $path = "opsperf/$name"

    Write-Module "$path/__init__.py" @"
from .pipeline import run

SITE = "$name"
"@
    Write-Module "$path/model.py" @'
from dataclasses import dataclass


@dataclass(frozen=True)
class Order:
    key: str
    sku: str
    units: int
    express: bool = False

    def valid(self):
        return bool(self.key and self.sku and self.units > 0)


@dataclass
class Allocation:
    order: Order
    units: int

    @property
    def remaining(self):
        return self.order.units - self.units
'@
    Write-Module "$path/policy.py" @"
from ..common import limit

REGION = "$region"
CAPACITY = $capacity
EXPRESS_RATE = $rate


def rank(order):
    weight = EXPRESS_RATE if order.express else 1
    return -(order.units * weight), order.key


def available(stock, sku):
    return limit(stock.get(sku, 0), 0, CAPACITY)


def reserve(order, stock):
    units = min(order.units, available(stock, order.sku))
    if units:
        stock[order.sku] -= units
    return units
"@
    Write-Module "$path/allocation.py" @'
from .model import Allocation
from .policy import rank, reserve


class Allocator:
    def __init__(self, stock):
        self.stock = dict(stock)
        self.rejected = []

    def allocate(self, orders):
        accepted = []
        for order in orders:
            if order.valid():
                accepted.append(order)
            else:
                self.rejected.append(order.key)
        for order in sorted(accepted, key=rank):
            yield Allocation(order, self.take(order))

    def take(self, order):
        return reserve(order, self.stock)
'@
    Write-Module "$path/report.py" @'
from ..common import merge_counts
from .policy import REGION


def summarize(allocations, rejected):
    shipped = {}
    remaining = {}
    for allocation in allocations:
        sku = allocation.order.sku
        if allocation.units:
            shipped = merge_counts(shipped, {sku: allocation.units})
        if allocation.remaining:
            remaining = merge_counts(remaining, {sku: allocation.remaining})
    return {
        "region": REGION,
        "shipped": shipped,
        "remaining": remaining,
        "rejected": sorted(rejected),
    }


def export_rows(report):
    for sku in sorted(report["shipped"]):
        yield report["region"], sku, report["shipped"][sku]
'@
    $extra = if ($partition % 2 -eq 0) { '    return (report, tuple(export_rows(report)))' } else { '    return (report, list(export_rows(report)))' }
    Write-Module "$path/pipeline.py" (@'
from .allocation import Allocator
from .model import Order
from .report import export_rows, summarize


def read_orders(rows):
    for key, sku, count, express in rows:
        try:
            units = int(count)
        except (TypeError, ValueError):
            units = 0
        yield Order(key, sku, units, express)


def run(rows, stock):
    allocator = Allocator(stock)
    allocations = list(allocator.allocate(read_orders(rows)))
    report = summarize(allocations, allocator.rejected)
'@ + [char]10 + $extra)
    Write-Module "tests/test_$name.py" @"
from opsperf.$name.pipeline import run


def test_partial_order():
    rows = [("A", "sku", 8, True), ("B", "sku", 2, False)]
    report, exported = run(rows, {"sku": 6})
    assert report["shipped"] == {"sku": 6}
    assert report["remaining"] == {"sku": 4}
    assert list(exported) == [("$region", "sku", 6)]


def test_invalid_count():
    report, exported = run([("bad", "sku", "invalid", False)], {"sku": 3})
    assert not exported
    assert report["rejected"] == ["bad"]
"@
}
$physical = ($manifest | ForEach-Object { $_.physical_lines } | Measure-Object -Sum).Sum
$summary = [ordered]@{
    schema_version = 1
    fixture = 'opsperf-v1'
    source_root = '.'
    encoding = 'UTF-8'
    newline = 'LF'
    partition_count = $partition
    python_file_count = $manifest.Count
    physical_lines = $physical
    nonblank_lines = $codeLines
    files = $manifest.ToArray()
}
$json = ($summary | ConvertTo-Json -Depth 5) + [char]10
[IO.File]::WriteAllText((Join-Path $OutputDirectory 'manifest.json'), $json, $utf8)
"partitions=$partition files=$($manifest.Count) physical=$physical nonblank=$codeLines"
