# Failure surface · finite test partitions

Completeness, field quality, and delivery are independent axes.

```mermaid
stateDiagram-v2
  [*] --> FetchPage
  FetchPage --> Retry: 429 / 500 / 503 / transport timeout
  Retry --> FetchPage: bounded wait / budget remains
  Retry --> Failed: exhausted / Retry-After too long
  FetchPage --> Failed: authorization / other terminal status / bad envelope
  FetchPage --> ValidatePage: valid JSON envelope
  ValidatePage --> Failed: missing ID / duplicate / inconsistent metadata
  ValidatePage --> FetchPage: hasNext
  ValidatePage --> Complete: no next + exact unique count
  Complete --> Score: valid collection
  Score --> FlaggedResult: any invalid scoring fields
  Score --> CleanResult: all scoring fields valid
  FlaggedResult --> ReviewPayload
  CleanResult --> ReviewPayload
  ReviewPayload --> SubmitOnce: explicit human authorization
```

| Partition | Test stimulus | Required observable result |
|---|---|---|
| Happy path | all three mock pages ultimately returned | 12 unique IDs, exact arrays, complete |
| Rate limit | 429 + Retry-After: 0 | retry and count, preserve page index |
| Rate limit too long | 429 + Retry-After: 300 | no partial report; specific terminal error |
| Transient 5xx | 503, then 500, then success | count both, recover same page |
| Permanent 5xx | 503 on every second-page attempt | stop at five attempts, no report |
| Timeout | response exceeds fixture timeout once | retry and record transport failure |
| Permanent timeout | every second-page response exceeds timeout | no report |
| Authentication | 401 | stop, no futile retry |
| Envelope | wrong top-level shape / missing ID | decoding failure, no report |
| Pagination | duplicate ID, changing total, wrong page, premature end, empty intermediate page | integrity failure, no report |
| Invalid fields | missing / null / incomplete BP / malformed temperature or age | zero contribution plus quality flag, keep patient |
| Boundary values | each partition, crossed BP components | exact score and maximum stage |
| Overlapping sets | mock patients with multiple flags | exact deterministic ID sets, no exclusive classification |
| Isolation | fixture tries vendor URL or assessment tries loopback | configuration refusal |
| POST | explicit command only; no retry | unknown outcomes must be checked before reuse; no live submission test |

Not an exhaustive graph of the physical world: unmodeled cases include upstream false-but-valid numeric data, concurrent upstream dataset mutation with unchanged counts/IDs, unreachable network vs timeout subtypes, date-format Retry-After beyond unit-level parsing, and the vendor's undocumented envelope variants. No unobserved guarantee is claimed. A valid result is green only for verified collection completeness; field-quality issues remain separately visible. An incomplete dataset is never a successful empty payload.
