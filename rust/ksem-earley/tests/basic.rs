use ksem_earley::*;

// 기호: 0 = S(비단말), 1 = a(단말). S → a S | a | (빈 규칙 없음)
fn g() -> Grammar {
    let rules = vec![
        Rule { lhs: 0, rhs: vec![1, 0], req: 1 << 1 },
        Rule { lhs: 0, rhs: vec![1], req: 1 << 1 },
    ];
    Grammar::new(2, 1, 0, rules, Some(0), None, Limits::default()).unwrap()
}

#[test]
fn parses_and_shares() {
    let g = g();
    let c = recognize(&g, &vec![vec![1]; 3], 0).unwrap();
    assert!(c.parsed(0));
    let d = extract_dag(&c, 0);
    // 해석이 하나뿐이므로 기호 노드마다 규칙 하나.
    assert!(d.sym_nodes.iter().all(|s| s.len() == 1));
}

#[test]
fn not_parsed_reports_prefix() {
    let g = g();
    // 두 번째 어절이 S 로 시작할 수 없는 품사(0번 = 비단말)라 첫 어절까지만 덮인다.
    let c = recognize(&g, &[vec![1], vec![0]], 0).unwrap();
    assert!(!c.parsed(0));
    assert_eq!(c.best_prefix(), 1);
}

#[test]
fn limits_are_errors_not_truncation() {
    let g = g();
    assert_eq!(recognize(&g, &vec![vec![1]; 64], 0).err(), Some(Error::LatticeLen(64)));
    let many = vec![Rule { lhs: 0, rhs: vec![1], req: 0 }; 257];
    assert!(Grammar::new(2, 1, 0, many, None, None, Limits::default()).is_err());
    assert_eq!(Grammar::new(65, 1, 0, vec![], None, None, Limits::default()).err(), Some(Error::NumSyms));
}

#[test]
fn certificate_checks() {
    let g = g();
    let lat = vec![vec![1]; 4];
    let c = recognize(&g, &lat, 0).unwrap();
    let (cert, missing) = certificate(&c);
    assert_eq!(missing, 0);
    assert_eq!(cert.len(), c.items.len());
    assert_eq!(check_certificate(&g, &lat, &cert), Ok(()));
    // 근거를 하나 망가뜨리면 검사가 잡는다.
    let mut bad = cert.clone();
    if let Some(e) = bad.iter_mut().find(|e| matches!(e.1, Just::Scan(_))) {
        e.0.k += 1;
    }
    assert!(check_certificate(&g, &lat, &bad).is_err());
}

#[test]
fn unpruned_chart_is_closed() {
    let g = g();
    for lat in [vec![vec![1]; 3], vec![vec![1], vec![0]]] {
        let c = recognize_with(&g, &lat, 0, false).unwrap();
        assert_eq!(check_closed(&g, &lat, 0, &c.items), Ok(()));
        let mut less = c.items.clone();
        less.pop();
        // 마지막 항목을 빼면 닫힘이 깨질 수 있다(완성 항목이면 반드시 깨짐).
        let _ = check_closed(&g, &lat, 0, &less);
    }
}
