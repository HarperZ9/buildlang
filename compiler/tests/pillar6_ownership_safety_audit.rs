//! Pillar 6 integration and MIR verification tests for the sound compile-time
//! CFG ownership, escape, borrow-aliasing, and strict-linear verifier
//! (`--strict-ownership`, `--ownership-manifest-json`, and
//! `--sovereign-audit --strict-ownership`).

use buildlang::codegen::{
    audit_mir_ownership_safety, compute_ownership_manifest_sha256,
    compute_sovereign_root_sha256_with_ownership, run_sovereign_mir_audit, BlockId, LocalId,
    MirBlock, MirConst, MirFnSig, MirFunction, MirLocal, MirModule, MirPlace, MirRValue, MirStmt,
    MirStmtKind, MirTerminator, MirType, MirValue, OwnershipManifest, OwnershipViolationKind,
    SovereignAuditConfig, SovereignAuditManifest, OWNERSHIP_MANIFEST_SCHEMA,
    SOVEREIGN_AUDIT_SCHEMA,
};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn buildc() -> Command {
    Command::new(env!("CARGO_BIN_EXE_buildc"))
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("compiler/ parent is repo root")
        .to_path_buf()
}

fn temp_dir(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "buildlang_pillar6_ownership_{tag}_{}_{}",
        std::process::id(),
        n
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

fn write_bld(dir: &Path, name: &str, src: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, src).expect("write .bld fixture");
    p
}

fn diag(out: &Output) -> String {
    format!(
        "status: {:?}\nstdout:\n{}\nstderr:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn linear_local(id: u32, name: &str, is_param: bool) -> MirLocal {
    let mut l = MirLocal::named(LocalId(id), name, MirType::Struct(Arc::from("Token")));
    l.is_param = is_param;
    l.annotations.push(Arc::from("linear"));
    l
}

// ============================================================================
// PART 1: VALID COMPLEX CFG PATTERNS (POLONIUS-GRADE PRECISION)
// ============================================================================

#[test]
fn valid_polonius_conditional_and_sequential_borrows_pass() {
    let mut m = MirModule::new("polonius_valid_borrows");
    let mut f = MirFunction::new(
        "branch_and_seq",
        MirFnSig::new(vec![MirType::Bool], MirType::i64()),
    );
    let mut cond = MirLocal::named(LocalId(0), "cond", MirType::Bool);
    cond.is_param = true;
    f.add_local(cond);
    f.add_local(MirLocal::named(LocalId(1), "x", MirType::i64()));
    f.add_local(MirLocal::named(
        LocalId(2),
        "r_then",
        MirType::Ptr(Box::new(MirType::i64())),
    ));
    f.add_local(MirLocal::named(
        LocalId(3),
        "r_else",
        MirType::Ptr(Box::new(MirType::i64())),
    ));
    f.add_local(MirLocal::named(
        LocalId(4),
        "r_after",
        MirType::Ptr(Box::new(MirType::i64())),
    ));

    // bb0: x = 1; if cond -> bb1 else bb2
    let mut b0 = MirBlock::new(BlockId(0));
    b0.push_stmt(MirStmt::assign(
        LocalId(1),
        MirRValue::Use(MirValue::Const(MirConst::Int(1, MirType::i64()))),
    ));
    b0.set_terminator(MirTerminator::If {
        cond: MirValue::Local(LocalId(0)),
        then_block: BlockId(1),
        else_block: BlockId(2),
    });

    // bb1: r_then = &mut x; *r_then = 10; goto bb3
    let mut b1 = MirBlock::new(BlockId(1));
    b1.push_stmt(MirStmt::assign(
        LocalId(2),
        MirRValue::Ref {
            is_mut: true,
            place: MirPlace::local(LocalId(1)),
        },
    ));
    b1.push_stmt(MirStmt::new(MirStmtKind::DerefAssign {
        ptr: LocalId(2),
        value: MirRValue::Use(MirValue::Const(MirConst::Int(10, MirType::i64()))),
    }));
    b1.set_terminator(MirTerminator::Goto(BlockId(3)));

    // bb2: r_else = &mut x; *r_else = 20; goto bb3
    let mut b2 = MirBlock::new(BlockId(2));
    b2.push_stmt(MirStmt::assign(
        LocalId(3),
        MirRValue::Ref {
            is_mut: true,
            place: MirPlace::local(LocalId(1)),
        },
    ));
    b2.push_stmt(MirStmt::new(MirStmtKind::DerefAssign {
        ptr: LocalId(3),
        value: MirRValue::Use(MirValue::Const(MirConst::Int(20, MirType::i64()))),
    }));
    b2.set_terminator(MirTerminator::Goto(BlockId(3)));

    // bb3: r_after = &mut x; *r_after = 30; return x
    let mut b3 = MirBlock::new(BlockId(3));
    b3.push_stmt(MirStmt::assign(
        LocalId(4),
        MirRValue::Ref {
            is_mut: true,
            place: MirPlace::local(LocalId(1)),
        },
    ));
    b3.push_stmt(MirStmt::new(MirStmtKind::DerefAssign {
        ptr: LocalId(4),
        value: MirRValue::Use(MirValue::Const(MirConst::Int(30, MirType::i64()))),
    }));
    b3.set_terminator(MirTerminator::Return(Some(MirValue::Local(LocalId(1)))));

    f.add_block(b0);
    f.add_block(b1);
    f.add_block(b2);
    f.add_block(b3);
    m.add_function(f);

    let res = audit_mir_ownership_safety(&m, "polonius_valid_borrows.bld").unwrap();
    assert!(res.passed, "expected pass, got {:?}", res.violations);
    assert!(res.ownership_safe);
    assert_eq!(res.violation_count, 0);
}

#[test]
fn valid_field_disjoint_mut_borrows_and_shared_borrows_pass() {
    let mut m = MirModule::new("field_disjoint");
    let mut f = MirFunction::new("disjoint", MirFnSig::new(vec![], MirType::i64()));
    f.add_local(MirLocal::named(
        LocalId(0),
        "pair",
        MirType::Struct(Arc::from("Pair")),
    ));
    f.add_local(MirLocal::named(
        LocalId(1),
        "ra",
        MirType::Ptr(Box::new(MirType::i64())),
    ));
    f.add_local(MirLocal::named(
        LocalId(2),
        "rb",
        MirType::Ptr(Box::new(MirType::i64())),
    ));
    f.add_local(MirLocal::named(
        LocalId(3),
        "s1",
        MirType::Ptr(Box::new(MirType::i64())),
    ));
    f.add_local(MirLocal::named(
        LocalId(4),
        "s2",
        MirType::Ptr(Box::new(MirType::i64())),
    ));
    f.add_local(MirLocal::named(LocalId(5), "v1", MirType::i64()));
    f.add_local(MirLocal::named(LocalId(6), "v2", MirType::i64()));

    let mut bb = MirBlock::new(BlockId(0));
    // Simultaneous &mut pair.a (field 0) and &mut pair.b (field 1)
    bb.push_stmt(MirStmt::assign(
        LocalId(1),
        MirRValue::Ref {
            is_mut: true,
            place: MirPlace::local(LocalId(0)).field(0, Arc::from("a"), MirType::i64()),
        },
    ));
    bb.push_stmt(MirStmt::assign(
        LocalId(2),
        MirRValue::Ref {
            is_mut: true,
            place: MirPlace::local(LocalId(0)).field(1, Arc::from("b"), MirType::i64()),
        },
    ));
    bb.push_stmt(MirStmt::new(MirStmtKind::DerefAssign {
        ptr: LocalId(1),
        value: MirRValue::Use(MirValue::Const(MirConst::Int(1, MirType::i64()))),
    }));
    bb.push_stmt(MirStmt::new(MirStmtKind::DerefAssign {
        ptr: LocalId(2),
        value: MirRValue::Use(MirValue::Const(MirConst::Int(2, MirType::i64()))),
    }));
    // Overlapping shared borrows &pair.a and &pair.a
    bb.push_stmt(MirStmt::assign(
        LocalId(3),
        MirRValue::Ref {
            is_mut: false,
            place: MirPlace::local(LocalId(0)).field(0, Arc::from("a"), MirType::i64()),
        },
    ));
    bb.push_stmt(MirStmt::assign(
        LocalId(4),
        MirRValue::Ref {
            is_mut: false,
            place: MirPlace::local(LocalId(0)).field(0, Arc::from("a"), MirType::i64()),
        },
    ));
    bb.push_stmt(MirStmt::assign(
        LocalId(5),
        MirRValue::Deref {
            ptr: MirValue::Local(LocalId(3)),
            pointee_ty: MirType::i64(),
        },
    ));
    bb.push_stmt(MirStmt::assign(
        LocalId(6),
        MirRValue::Deref {
            ptr: MirValue::Local(LocalId(4)),
            pointee_ty: MirType::i64(),
        },
    ));
    bb.set_terminator(MirTerminator::Return(Some(MirValue::Local(LocalId(6)))));
    f.add_block(bb);
    m.add_function(f);

    let res = audit_mir_ownership_safety(&m, "field_disjoint.bld").unwrap();
    assert!(res.passed, "expected pass, got {:?}", res.violations);
}

#[test]
fn valid_reinit_after_move_and_linear_consumed_on_all_branches_pass() {
    let mut m = MirModule::new("linear_reinit_valid");
    let mut f = MirFunction::new(
        "reinit_and_branch",
        MirFnSig::new(vec![MirType::Bool], MirType::Void),
    );
    let mut cond = MirLocal::named(LocalId(0), "cond", MirType::Bool);
    cond.is_param = true;
    f.add_local(cond);
    f.add_local(linear_local(1, "tok", true));

    // bb0: consume(tok) -> bb1 (re-init tok)
    let mut b0 = MirBlock::new(BlockId(0));
    b0.set_terminator(MirTerminator::Call {
        func: MirValue::Function(Arc::from("consume")),
        args: vec![MirValue::Local(LocalId(1))],
        dest: None,
        target: Some(BlockId(1)),
        unwind: None,
    });

    // bb1: tok = make_token() -> bb2
    let mut b1 = MirBlock::new(BlockId(1));
    b1.set_terminator(MirTerminator::Call {
        func: MirValue::Function(Arc::from("make_token")),
        args: vec![],
        dest: Some(LocalId(1)),
        target: Some(BlockId(2)),
        unwind: None,
    });

    // bb2: if cond -> bb3 else bb4
    let mut b2 = MirBlock::new(BlockId(2));
    b2.set_terminator(MirTerminator::If {
        cond: MirValue::Local(LocalId(0)),
        then_block: BlockId(3),
        else_block: BlockId(4),
    });

    // bb3: consume(tok) -> bb5 (early return)
    let mut b3 = MirBlock::new(BlockId(3));
    b3.set_terminator(MirTerminator::Call {
        func: MirValue::Function(Arc::from("consume")),
        args: vec![MirValue::Local(LocalId(1))],
        dest: None,
        target: Some(BlockId(5)),
        unwind: None,
    });

    // bb4: consume(tok) -> bb6 (normal merge return)
    let mut b4 = MirBlock::new(BlockId(4));
    b4.set_terminator(MirTerminator::Call {
        func: MirValue::Function(Arc::from("consume")),
        args: vec![MirValue::Local(LocalId(1))],
        dest: None,
        target: Some(BlockId(6)),
        unwind: None,
    });

    let mut b5 = MirBlock::new(BlockId(5));
    b5.set_terminator(MirTerminator::Return(None));

    let mut b6 = MirBlock::new(BlockId(6));
    b6.set_terminator(MirTerminator::Return(None));

    f.add_block(b0);
    f.add_block(b1);
    f.add_block(b2);
    f.add_block(b3);
    f.add_block(b4);
    f.add_block(b5);
    f.add_block(b6);
    m.add_function(f);

    let res = audit_mir_ownership_safety(&m, "linear_reinit_valid.bld").unwrap();
    assert!(res.passed, "expected pass, got {:?}", res.violations);
}

#[test]
fn valid_returning_param_ref_passes() {
    let mut m = MirModule::new("param_ref_ok");
    let mut f = MirFunction::new(
        "identity_ref",
        MirFnSig::new(
            vec![MirType::Ptr(Box::new(MirType::i64()))],
            MirType::Ptr(Box::new(MirType::i64())),
        ),
    );
    let mut p = MirLocal::named(LocalId(0), "p", MirType::Ptr(Box::new(MirType::i64())));
    p.is_param = true;
    f.add_local(p);
    f.add_local(MirLocal::named(
        LocalId(1),
        "r",
        MirType::Ptr(Box::new(MirType::i64())),
    ));
    let mut bb = MirBlock::new(BlockId(0));
    bb.push_stmt(MirStmt::assign(
        LocalId(1),
        MirRValue::Use(MirValue::Local(LocalId(0))),
    ));
    bb.set_terminator(MirTerminator::Return(Some(MirValue::Local(LocalId(1)))));
    f.add_block(bb);
    m.add_function(f);

    let res = audit_mir_ownership_safety(&m, "param_ref_ok.bld").unwrap();
    assert!(res.passed, "expected pass, got {:?}", res.violations);
}

// ============================================================================
// PART 2: FAIL-CLOSED REJECTION OF ALL 4 MEMORY-SAFETY VIOLATIONS
// ============================================================================

#[test]
fn rejects_use_after_move_across_branch_and_loop() {
    // 1. Branch MaybeMoved followed by use at merge.
    let mut m = MirModule::new("uam_branch_loop");
    let mut f = MirFunction::new(
        "branch_uam",
        MirFnSig::new(vec![MirType::Bool], MirType::Void),
    );
    let mut cond = MirLocal::named(LocalId(0), "cond", MirType::Bool);
    cond.is_param = true;
    f.add_local(cond);
    let mut v = MirLocal::named(LocalId(1), "buf", MirType::Vec(Box::new(MirType::i64())));
    v.is_param = true;
    f.add_local(v);

    let mut b0 = MirBlock::new(BlockId(0));
    b0.set_terminator(MirTerminator::If {
        cond: MirValue::Local(LocalId(0)),
        then_block: BlockId(1),
        else_block: BlockId(2),
    });
    let mut b1 = MirBlock::new(BlockId(1));
    b1.set_terminator(MirTerminator::Call {
        func: MirValue::Function(Arc::from("take_vec")),
        args: vec![MirValue::Local(LocalId(1))],
        dest: None,
        target: Some(BlockId(2)),
        unwind: None,
    });
    let mut b2 = MirBlock::new(BlockId(2));
    // buf is MaybeMoved here -> second move must fail closed!
    b2.set_terminator(MirTerminator::Call {
        func: MirValue::Function(Arc::from("take_vec")),
        args: vec![MirValue::Local(LocalId(1))],
        dest: None,
        target: Some(BlockId(3)),
        unwind: None,
    });
    let mut b3 = MirBlock::new(BlockId(3));
    b3.set_terminator(MirTerminator::Return(None));
    f.add_block(b0);
    f.add_block(b1);
    f.add_block(b2);
    f.add_block(b3);
    m.add_function(f);

    // 2. Loop back-edge double-move.
    let mut f2 = MirFunction::new(
        "loop_uam",
        MirFnSig::new(vec![MirType::Bool], MirType::Void),
    );
    let mut c2 = MirLocal::named(LocalId(0), "cond", MirType::Bool);
    c2.is_param = true;
    f2.add_local(c2);
    let mut v2 = MirLocal::named(LocalId(1), "s", MirType::Struct(Arc::from("BuildString")));
    v2.is_param = true;
    f2.add_local(v2);

    let mut lb0 = MirBlock::new(BlockId(0));
    lb0.set_terminator(MirTerminator::Goto(BlockId(1)));
    let mut lb1 = MirBlock::new(BlockId(1));
    lb1.set_terminator(MirTerminator::If {
        cond: MirValue::Local(LocalId(0)),
        then_block: BlockId(2),
        else_block: BlockId(3),
    });
    let mut lb2 = MirBlock::new(BlockId(2));
    lb2.set_terminator(MirTerminator::Call {
        func: MirValue::Function(Arc::from("consume_str")),
        args: vec![MirValue::Local(LocalId(1))],
        dest: None,
        target: Some(BlockId(1)),
        unwind: None,
    });
    let mut lb3 = MirBlock::new(BlockId(3));
    lb3.set_terminator(MirTerminator::Return(None));
    f2.add_block(lb0);
    f2.add_block(lb1);
    f2.add_block(lb2);
    f2.add_block(lb3);
    m.add_function(f2);

    let res = audit_mir_ownership_safety(&m, "uam_branch_loop.bld").unwrap();
    assert!(!res.passed);
    assert!(res
        .violations
        .iter()
        .any(|v| v.function == "branch_uam" && v.kind == OwnershipViolationKind::UseAfterMove));
    assert!(res
        .violations
        .iter()
        .any(|v| v.function == "loop_uam" && v.kind == OwnershipViolationKind::UseAfterMove));
}

#[test]
fn rejects_linear_leaks_on_early_return_and_overwrite() {
    let mut m = MirModule::new("lin_leaks");

    // 1. Early return without consuming linear token.
    let mut f1 = MirFunction::new(
        "early_return_leak",
        MirFnSig::new(vec![MirType::Bool], MirType::Void),
    );
    let mut c = MirLocal::named(LocalId(0), "cond", MirType::Bool);
    c.is_param = true;
    f1.add_local(c);
    f1.add_local(linear_local(1, "tok", true));
    let mut b0 = MirBlock::new(BlockId(0));
    b0.set_terminator(MirTerminator::If {
        cond: MirValue::Local(LocalId(0)),
        then_block: BlockId(1),
        else_block: BlockId(2),
    });
    let mut b1 = MirBlock::new(BlockId(1));
    b1.set_terminator(MirTerminator::Return(None)); // leak!
    let mut b2 = MirBlock::new(BlockId(2));
    b2.set_terminator(MirTerminator::Call {
        func: MirValue::Function(Arc::from("consume")),
        args: vec![MirValue::Local(LocalId(1))],
        dest: None,
        target: Some(BlockId(3)),
        unwind: None,
    });
    let mut b3 = MirBlock::new(BlockId(3));
    b3.set_terminator(MirTerminator::Return(None));
    f1.add_block(b0);
    f1.add_block(b1);
    f1.add_block(b2);
    f1.add_block(b3);
    m.add_function(f1);

    // 2. Overwriting a live #[linear] local without consuming it first.
    let mut f2 = MirFunction::new("overwrite_leak", MirFnSig::new(vec![], MirType::Void));
    f2.add_local(linear_local(0, "tok", true));
    let mut ob0 = MirBlock::new(BlockId(0));
    ob0.set_terminator(MirTerminator::Call {
        func: MirValue::Function(Arc::from("make_token")),
        args: vec![],
        dest: Some(LocalId(0)), // overwrites live tok!
        target: Some(BlockId(1)),
        unwind: None,
    });
    let mut ob1 = MirBlock::new(BlockId(1));
    ob1.set_terminator(MirTerminator::Call {
        func: MirValue::Function(Arc::from("consume")),
        args: vec![MirValue::Local(LocalId(0))],
        dest: None,
        target: Some(BlockId(2)),
        unwind: None,
    });
    let mut ob2 = MirBlock::new(BlockId(2));
    ob2.set_terminator(MirTerminator::Return(None));
    f2.add_block(ob0);
    f2.add_block(ob1);
    f2.add_block(ob2);
    m.add_function(f2);

    let res = audit_mir_ownership_safety(&m, "lin_leaks.bld").unwrap();
    assert!(!res.passed);
    assert!(res
        .violations
        .iter()
        .any(|v| v.function == "early_return_leak"
            && v.kind == OwnershipViolationKind::LinearResourceLeak));
    assert!(res
        .violations
        .iter()
        .any(|v| v.function == "overwrite_leak"
            && v.kind == OwnershipViolationKind::LinearResourceLeak));
}

#[test]
fn rejects_dangling_return_global_store_and_use_after_owner_move() {
    let mut m = MirModule::new("dangling_traps");

    // 1. Returning &local stack variable.
    let mut f1 = MirFunction::new(
        "ret_local_ref",
        MirFnSig::new(vec![], MirType::Ptr(Box::new(MirType::i64()))),
    );
    f1.add_local(MirLocal::named(LocalId(0), "local_x", MirType::i64()));
    f1.add_local(MirLocal::named(
        LocalId(1),
        "r",
        MirType::Ptr(Box::new(MirType::i64())),
    ));
    let mut b0 = MirBlock::new(BlockId(0));
    b0.push_stmt(MirStmt::assign(
        LocalId(0),
        MirRValue::Use(MirValue::Const(MirConst::Int(42, MirType::i64()))),
    ));
    b0.push_stmt(MirStmt::assign(
        LocalId(1),
        MirRValue::Ref {
            is_mut: false,
            place: MirPlace::local(LocalId(0)),
        },
    ));
    b0.set_terminator(MirTerminator::Return(Some(MirValue::Local(LocalId(1)))));
    f1.add_block(b0);
    m.add_function(f1);

    // 2. Storing &local into a module global.
    let mut f2 = MirFunction::new("store_local_global", MirFnSig::new(vec![], MirType::Void));
    f2.add_local(MirLocal::named(LocalId(0), "local_y", MirType::i64()));
    f2.add_local(MirLocal::named(
        LocalId(1),
        "r",
        MirType::Ptr(Box::new(MirType::i64())),
    ));
    let mut g0 = MirBlock::new(BlockId(0));
    g0.push_stmt(MirStmt::assign(
        LocalId(1),
        MirRValue::Ref {
            is_mut: false,
            place: MirPlace::local(LocalId(0)),
        },
    ));
    g0.push_stmt(MirStmt::new(MirStmtKind::GlobalStore {
        name: Arc::from("GLOBAL_PTR"),
        value: MirRValue::Use(MirValue::Local(LocalId(1))),
    }));
    g0.set_terminator(MirTerminator::Return(None));
    f2.add_block(g0);
    m.add_function(f2);

    // 3. Dereferencing ref after owned Vec was moved.
    let mut f3 = MirFunction::new("deref_after_move", MirFnSig::new(vec![], MirType::Void));
    let mut owner = MirLocal::named(LocalId(0), "v", MirType::Vec(Box::new(MirType::i64())));
    owner.is_param = true;
    f3.add_local(owner);
    f3.add_local(MirLocal::named(
        LocalId(1),
        "r",
        MirType::Ptr(Box::new(MirType::Vec(Box::new(MirType::i64())))),
    ));
    f3.add_local(MirLocal::named(
        LocalId(2),
        "sink",
        MirType::Vec(Box::new(MirType::i64())),
    ));
    let mut d0 = MirBlock::new(BlockId(0));
    d0.push_stmt(MirStmt::assign(
        LocalId(1),
        MirRValue::Ref {
            is_mut: false,
            place: MirPlace::local(LocalId(0)),
        },
    ));
    d0.set_terminator(MirTerminator::Call {
        func: MirValue::Function(Arc::from("drop_vec")),
        args: vec![MirValue::Local(LocalId(0))],
        dest: None,
        target: Some(BlockId(1)),
        unwind: None,
    });
    let mut d1 = MirBlock::new(BlockId(1));
    d1.push_stmt(MirStmt::assign(
        LocalId(2),
        MirRValue::Deref {
            ptr: MirValue::Local(LocalId(1)),
            pointee_ty: MirType::Vec(Box::new(MirType::i64())),
        },
    ));
    d1.set_terminator(MirTerminator::Return(None));
    f3.add_block(d0);
    f3.add_block(d1);
    m.add_function(f3);

    let res = audit_mir_ownership_safety(&m, "dangling_traps.bld").unwrap();
    assert!(!res.passed);
    assert!(
        res.violations
            .iter()
            .any(|v| v.function == "ret_local_ref"
                && v.kind == OwnershipViolationKind::DanglingEscape)
    );
    assert!(res
        .violations
        .iter()
        .any(|v| v.function == "store_local_global"
            && v.kind == OwnershipViolationKind::DanglingEscape));
    assert!(res
        .violations
        .iter()
        .any(|v| v.function == "deref_after_move"
            && v.kind == OwnershipViolationKind::DanglingEscape));
}

#[test]
fn rejects_aliasing_mut_and_shared_borrows_and_write_while_borrowed() {
    let mut m = MirModule::new("aliasing_traps");

    // 1. Overlapping &x and &mut x.
    let mut f1 = MirFunction::new("shared_then_mut", MirFnSig::new(vec![], MirType::i64()));
    f1.add_local(MirLocal::named(LocalId(0), "x", MirType::i64()));
    f1.add_local(MirLocal::named(
        LocalId(1),
        "r_shared",
        MirType::Ptr(Box::new(MirType::i64())),
    ));
    f1.add_local(MirLocal::named(
        LocalId(2),
        "r_mut",
        MirType::Ptr(Box::new(MirType::i64())),
    ));
    f1.add_local(MirLocal::named(LocalId(3), "out", MirType::i64()));
    let mut b0 = MirBlock::new(BlockId(0));
    b0.push_stmt(MirStmt::assign(
        LocalId(0),
        MirRValue::Use(MirValue::Const(MirConst::Int(5, MirType::i64()))),
    ));
    b0.push_stmt(MirStmt::assign(
        LocalId(1),
        MirRValue::Ref {
            is_mut: false,
            place: MirPlace::local(LocalId(0)),
        },
    ));
    b0.push_stmt(MirStmt::assign(
        LocalId(2),
        MirRValue::Ref {
            is_mut: true,
            place: MirPlace::local(LocalId(0)),
        },
    ));
    b0.push_stmt(MirStmt::new(MirStmtKind::DerefAssign {
        ptr: LocalId(2),
        value: MirRValue::Use(MirValue::Const(MirConst::Int(99, MirType::i64()))),
    }));
    b0.push_stmt(MirStmt::assign(
        LocalId(3),
        MirRValue::Deref {
            ptr: MirValue::Local(LocalId(1)),
            pointee_ty: MirType::i64(),
        },
    ));
    b0.set_terminator(MirTerminator::Return(Some(MirValue::Local(LocalId(3)))));
    f1.add_block(b0);
    m.add_function(f1);

    // 2. Direct write to x while &x is live.
    let mut f2 = MirFunction::new("write_while_shared", MirFnSig::new(vec![], MirType::i64()));
    f2.add_local(MirLocal::named(LocalId(0), "x", MirType::i64()));
    f2.add_local(MirLocal::named(
        LocalId(1),
        "r",
        MirType::Ptr(Box::new(MirType::i64())),
    ));
    f2.add_local(MirLocal::named(LocalId(2), "out", MirType::i64()));
    let mut w0 = MirBlock::new(BlockId(0));
    w0.push_stmt(MirStmt::assign(
        LocalId(0),
        MirRValue::Use(MirValue::Const(MirConst::Int(1, MirType::i64()))),
    ));
    w0.push_stmt(MirStmt::assign(
        LocalId(1),
        MirRValue::Ref {
            is_mut: false,
            place: MirPlace::local(LocalId(0)),
        },
    ));
    w0.push_stmt(MirStmt::assign(
        LocalId(0),
        MirRValue::Use(MirValue::Const(MirConst::Int(2, MirType::i64()))),
    ));
    w0.push_stmt(MirStmt::assign(
        LocalId(2),
        MirRValue::Deref {
            ptr: MirValue::Local(LocalId(1)),
            pointee_ty: MirType::i64(),
        },
    ));
    w0.set_terminator(MirTerminator::Return(Some(MirValue::Local(LocalId(2)))));
    f2.add_block(w0);
    m.add_function(f2);

    let res = audit_mir_ownership_safety(&m, "aliasing_traps.bld").unwrap();
    assert!(!res.passed);
    assert!(res
        .violations
        .iter()
        .any(|v| v.function == "shared_then_mut"
            && v.kind == OwnershipViolationKind::AliasingMutableBorrow));
    assert!(res
        .violations
        .iter()
        .any(|v| v.function == "write_while_shared"
            && v.kind == OwnershipViolationKind::AliasingMutableBorrow));
}

#[test]
fn sovereign_audit_isolates_pillar6_failure_with_extended_root() {
    let mut m = MirModule::new("sov_p6_fail");
    let mut f = MirFunction::new(
        "dangling_fn",
        MirFnSig::new(vec![], MirType::Ptr(Box::new(MirType::i64()))),
    );
    f.add_local(MirLocal::named(LocalId(0), "x", MirType::i64()));
    f.add_local(MirLocal::named(
        LocalId(1),
        "r",
        MirType::Ptr(Box::new(MirType::i64())),
    ));
    let mut bb = MirBlock::new(BlockId(0));
    bb.push_stmt(MirStmt::assign(
        LocalId(0),
        MirRValue::Use(MirValue::Const(MirConst::Int(7, MirType::i64()))),
    ));
    bb.push_stmt(MirStmt::assign(
        LocalId(1),
        MirRValue::Ref {
            is_mut: false,
            place: MirPlace::local(LocalId(0)),
        },
    ));
    bb.set_terminator(MirTerminator::Return(Some(MirValue::Local(LocalId(1)))));
    f.add_block(bb);
    m.add_function(f);

    let cfg = SovereignAuditConfig {
        include_ownership: true,
        ..SovereignAuditConfig::default()
    };
    let res = run_sovereign_mir_audit(&m, "sov_p6_fail.bld", &cfg).unwrap();
    assert!(!res.passed);
    assert_eq!(res.pillars_total, 5);
    assert_eq!(res.pillars_passed, 4);
    assert_eq!(res.failing_pillars, vec!["strict_ownership"]);
    let own = res.ownership.as_ref().expect("ownership manifest present");
    assert!(!own.passed);
    assert_eq!(
        compute_sovereign_root_sha256_with_ownership(
            &res.effect.manifest_sha256,
            &res.wcet.manifest_sha256,
            &res.constant_time.manifest_sha256,
            &res.determinism.manifest_sha256,
            &own.manifest_sha256,
        ),
        res.sovereign_root_sha256
    );
}

// ============================================================================
// PART 3: END-TO-END CLI TESTS (`buildc check` & `buildc build`)
// ============================================================================

#[test]
fn cli_check_strict_ownership_passes_clean_kernel_deterministically() {
    let dir = temp_dir("cli_clean");
    let src = r#"
fn safe_update(a: i64, b: i64) -> i64 {
    let mut x: i64 = a;
    let r1: &mut i64 = &mut x;
    *r1 = *r1 + b;
    let r2: &mut i64 = &mut x;
    *r2 = *r2 * 2;
    x
}

fn main() -> i32 {
    let v: i64 = safe_update(10, 5);
    if v == 30 { 0 } else { 1 }
}
"#;
    let p = write_bld(&dir, "clean_ownership.bld", src);
    let run_once = || {
        let out = buildc()
            .args([
                "check",
                p.to_str().unwrap(),
                "--strict-ownership",
                "--ownership-manifest-json",
            ])
            .output()
            .expect("run buildc check --strict-ownership");
        assert!(
            out.status.success(),
            "clean sequential mut borrows MUST pass --strict-ownership:\n{}",
            diag(&out)
        );
        out.stdout
    };

    let b1 = run_once();
    let b2 = run_once();
    let b3 = run_once();
    assert_eq!(b1, b2, "run 1 and run 2 JSON must be byte-identical");
    assert_eq!(b2, b3, "run 2 and run 3 JSON must be byte-identical");

    let m: OwnershipManifest = serde_json::from_slice(&b1).expect("parse ownership manifest");
    assert_eq!(m.schema, OWNERSHIP_MANIFEST_SCHEMA);
    assert!(m.passed && m.ownership_safe);
    assert_eq!(m.violation_count, 0);
    assert_eq!(
        compute_ownership_manifest_sha256(&m).unwrap(),
        m.manifest_sha256
    );
}

#[test]
fn cli_check_and_build_reject_dangling_and_aliasing_traps_fail_closed() {
    let dir = temp_dir("cli_alias_trap");
    // Duplicating a live `&mut i64` through a binding bypasses the AST
    // single-block borrow check and is caught by Pillar 6 MIR loan-liveness.
    let src = r#"
fn bad_alias() -> i64 {
    let mut x: i64 = 1;
    let r1: &mut i64 = &mut x;
    let r2: &mut i64 = r1;
    *r1 = 10;
    *r2 = 20;
    *r1 + *r2
}

fn main() -> i32 {
    let v: i64 = bad_alias();
    if v > 0 { 0 } else { 1 }
}
"#;
    let p = write_bld(&dir, "main.bld", src);

    // 1. `buildc check --strict-ownership --ownership-manifest-json`
    let out = buildc()
        .args([
            "check",
            p.to_str().unwrap(),
            "--strict-ownership",
            "--ownership-manifest-json",
        ])
        .output()
        .expect("run buildc check --strict-ownership on aliasing trap");
    assert!(
        !out.status.success(),
        "overlapping &mut x MUST fail closed:\n{}",
        diag(&out)
    );
    let m: OwnershipManifest = serde_json::from_slice(&out.stdout).unwrap();
    assert!(!m.passed && !m.ownership_safe);
    let v = m
        .violations
        .iter()
        .find(|v| v.function == "main" && v.kind == OwnershipViolationKind::AliasingMutableBorrow)
        .expect("main must transitively report aliasing_mutable_borrow");
    assert_eq!(v.call_chain, vec!["main", "bad_alias"]);

    // 2. `buildc check --sovereign-audit --strict-ownership --sovereign-manifest-json`
    let sov = buildc()
        .args([
            "check",
            p.to_str().unwrap(),
            "--sovereign-audit",
            "--strict-ownership",
            "--sovereign-manifest-json",
        ])
        .output()
        .expect("run sovereign audit + strict ownership on aliasing trap");
    assert!(!sov.status.success(), "sovereign+p6 MUST fail closed");
    let sm: SovereignAuditManifest = serde_json::from_slice(&sov.stdout).unwrap();
    assert_eq!(sm.schema, SOVEREIGN_AUDIT_SCHEMA);
    assert!(!sm.passed);
    assert_eq!(sm.pillars_total, 5);
    assert_eq!(sm.failing_pillars, vec!["strict_ownership"]);
    assert!(sm.ownership.as_ref().is_some_and(|o| !o.passed));

    // 3. `buildc build --emit c --strict-ownership`
    let bld = buildc()
        .args([
            "build",
            dir.to_str().unwrap(),
            "--emit",
            "c",
            "--strict-ownership",
        ])
        .output()
        .expect("run buildc build --strict-ownership on aliasing trap");
    assert!(
        !bld.status.success(),
        "buildc build --strict-ownership MUST reject aliasing trap:\n{}",
        diag(&bld)
    );
    assert!(String::from_utf8_lossy(&bld.stderr).contains("AliasingMutableBorrow"));
}

#[test]
fn cli_sovereign_audit_with_strict_ownership_sweeps_buildos_core() {
    let buildos_dir = repo_root().join("universe").join("buildos-core");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&buildos_dir)
        .expect("read universe/buildos-core")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("bld"))
        .collect();
    files.sort();
    assert!(files.len() >= 5, "expected >= 5 buildos-core modules");

    let mut total_fns = 0usize;
    for file in &files {
        let out = buildc()
            .args([
                "check",
                file.to_str().unwrap(),
                "--sovereign-audit",
                "--strict-ownership",
                "--sovereign-manifest-json",
            ])
            .output()
            .expect("run 5-pillar sovereign+ownership audit on buildos-core");
        assert!(
            out.status.success(),
            "buildos-core module `{}` failed sovereign+ownership audit:\n{}",
            file.display(),
            diag(&out)
        );
        let m: SovereignAuditManifest = serde_json::from_slice(&out.stdout).unwrap();
        assert!(m.passed);
        assert_eq!(m.pillars_passed, 5);
        assert_eq!(m.pillars_total, 5);
        let own = m.ownership.as_ref().expect("ownership manifest present");
        assert!(own.passed && own.ownership_safe);
        assert_eq!(
            compute_sovereign_root_sha256_with_ownership(
                &m.effect.manifest_sha256,
                &m.wcet.manifest_sha256,
                &m.constant_time.manifest_sha256,
                &m.determinism.manifest_sha256,
                &own.manifest_sha256,
            ),
            m.sovereign_root_sha256
        );
        total_fns += own.function_count;
    }
    assert!(total_fns >= 60);
}
