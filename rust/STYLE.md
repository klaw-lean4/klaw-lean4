# Rust 포팅 스타일 안내

`rust/` 아래 크레이트(파이썬 단계를 옮긴 것)에 쓰는 규칙입니다. 목표는 파이썬 판과 **바이트 단위로 같은 결과**를 내면서 메모리를 덜 쓰는 것입니다. 이 안내는 아래 두 공개 자료와 GoF 설계 패턴에서 이 저장소에 맞는 것만 골랐습니다. 법령 판단의 근거가 아니라 코드 작성 규칙입니다.

- Rust Design Patterns (rust-unofficial, 줄여서 RDP): 관용구 2장, 패턴 3장, 반패턴 4장
- Comprehensive Rust (Google, 줄여서 CR): Smart Pointers, Error Handling, Unsafe Rust, Newtype Pattern 장

## 1. 결과가 같아야 한다

- 각 크레이트는 파이썬 판과 결과를 대조하는 스크립트(`compare*.py`)를 함께 둡니다. 순서까지 같아야 합니다(항목 삽입 순서, 정렬 동점 처리).
- 파이썬이 `set`·`dict` 순서에 기대는 곳은 먼저 이슈로 남기고(예: #202, #206) Rust 쪽은 정해진 순서를 씁니다.

## 2. 상한은 오류로 알린다

- 고정 상한(기호 64, 규칙 256, 어절 63, 읽기 16 등)을 넘으면 잘라 내지 않고 `Result` 의 오류로 돌려줍니다. 오류 enum 에는 `Display` 와 `std::error::Error` 를 구현합니다(CR "Error Handling").
- 라이브러리는 `panic!`·`unwrap` 으로 입력 오류를 다루지 않습니다. `unwrap` 은 불변식이 코드로 보장될 때만 쓰고 이유를 주석으로 적습니다.

## 3. 타입으로 섞임을 막는다

- 번호 종류가 둘 이상이면 newtype 으로 나눕니다(RDP 3.1.3 Newtype, CR "Newtype Pattern"). 예: `ksem-fast-py` 의 의미값 번호 `Vid(u32)` 는 포리스트 노드 번호(`usize`)와 섞이지 않습니다.
- 경우가 나뉘는 자료는 `enum` 으로 두고 `match` 로 빠짐없이 다룹니다. 새 경우가 생기면 컴파일러가 처리 누락을 알려 줍니다.

## 4. 빌림 검사기를 `clone` 으로 달래지 않는다

- RDP 4.1 "Clone to satisfy the borrow checker" 는 반패턴입니다. 대신 다음을 씁니다.
  - 따로 빌릴 수 있게 구조체를 나눈다(RDP 3.3.1 Struct decomposition). 예: 값 표 `Vals` 와 평가기 `Eval` 을 나눔.
  - 읽기만 하는 큰 자료는 `&'a` 참조로 두고, 메서드 안에서 참조를 꺼내 쓴다(`let dag: &'a Dag = self.dag;`).
  - 여러 곳이 함께 읽는 값은 `Rc<[T]>` 로 나눠 가진다(CR "Smart Pointers"). 예: 해시 콘싱한 튜플.
  - 상태를 바꾸며 값을 옮길 때는 `std::mem::take`/`replace`(RDP 2.7).
- `Copy` 인 작은 값(예: 16개 이하의 `(비용, 번호)`)을 복사하는 것은 괜찮습니다.

## 5. 인자는 빌린 타입으로

- `&String`·`&Vec<T>` 대신 `&str`·`&[T]` 를 받습니다(RDP 2.1).

## 6. 크레이트는 작게, `unsafe` 는 가두기

- 단계 하나에 크레이트 하나를 둡니다(RDP 3.3.2 Prefer small crates). 파이썬 바인딩(PyO3)은 계산 크레이트와 따로 둡니다. 예: `ksem-earley`(계산)와 `ksem-fast-py`(바인딩).
- `unsafe` 는 쓰지 않는 것이 기본입니다. 꼭 필요하면 작은 모듈에 가두고 안전 조건을 주석으로 적습니다(RDP 3.3.3, CR "Unsafe Rust").

## 7. 경고는 CI 에서 막는다

- 소스에 `#![deny(warnings)]` 를 쓰지 않습니다(RDP 4.2 반패턴: 컴파일러가 새 경고를 더하면 빌드가 깨짐). `cargo clippy` 경고는 고치고, 막아야 하면 CI 명령줄(`-D warnings`)에서 막습니다.

## 8. 무거운 실행

- 팀 서버에서 `cargo build`·대조 스크립트는 빌드 줄로 돌리고 메모리 상한을 겁니다(팀 규칙).

## 9. GoF 패턴을 Rust 로 옮길 때

클래스 계층 대신 `enum` + `match`, 트레잇, 클로저를 씁니다. 이 저장소에서 쓰는 짝은 다음과 같습니다.

| GoF 패턴 | 이 저장소의 쓰임 | Rust 표현 |
|---|---|---|
| Interpreter | 의미 규칙 연산(`OP_TAG1`, `OP_NP_HEAD` …)을 값에 적용 | 연산 `enum`(지금은 번호) + `match` 한 곳(`apply`) |
| Composite | 조·항·호·목 트리, IR 튜플 | 재귀 `enum`, 자식은 `Vec`/`Rc<[T]>` |
| Visitor | IR·포리스트를 훑는 검사 | 트레잇에 노드별 메서드, 또는 재귀 함수 + `match`(RDP 3.1.6) |
| Strategy | 읽기 상한(K)·비용 필터, 예측 줄이기(요구 마스크) | 설정 값이나 트레잇 매개변수(RDP 3.1.5). 예: `recognize_with(.., prune)`, `Limits` |
| Builder | 빌드·단계 설정처럼 인자가 많은 생성 | 설정 구조체 + `Default`(RDP 2.4, 3.2.1) |
| Chain of Responsibility | "다만", "…에도 불구하고" 예외 층 | 우선순위 순서의 규칙 목록을 앞에서부터 `find_map`. 각 층은 `Option` 을 돌려준다 |

패턴은 코드가 자연스럽게 그 모양일 때만 씁니다. 패턴을 쓰려고 구조를 늘리지 않습니다(RDP 1장 KISS).
