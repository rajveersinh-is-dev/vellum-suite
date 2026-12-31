use super::*;

#[test]
fn multi_column_order_by_with_nulls() {
    let mut db = Database::new("OrderDB");
    db.execute_script(
        "CREATE TABLE emp (id INTEGER PRIMARY KEY, dept TEXT, salary REAL);\n\
         INSERT INTO emp VALUES (1, 'Eng', 120.0);\n\
         INSERT INTO emp VALUES (2, 'Eng', NULL);\n\
         INSERT INTO emp VALUES (3, 'Eng', 150.0);\n\
         INSERT INTO emp VALUES (4, 'Sales', 90.0);\n\
         INSERT INTO emp VALUES (5, 'Sales', 110.0);\n\
         INSERT INTO emp VALUES (6, NULL, 80.0);\n",
    )
    .unwrap();

    let res = db
        .execute_sql(
            "SELECT id, dept, salary FROM emp ORDER BY dept ASC NULLS LAST, salary DESC NULLS LAST",
        )
        .unwrap();
    let ids: Vec<i64> = res
        .rows
        .iter()
        .map(|r| match r[0] {
            Value::Integer(v) => v,
            _ => panic!("expected integer id"),
        })
        .collect();
    assert_eq!(ids, vec![3, 1, 2, 5, 4, 6]);

    let nulls_first = db
        .execute_sql("SELECT id FROM emp ORDER BY dept ASC NULLS FIRST, salary ASC NULLS FIRST")
        .unwrap();
    let ids_first: Vec<i64> = nulls_first
        .rows
        .iter()
        .map(|r| match r[0] {
            Value::Integer(v) => v,
            _ => panic!("expected integer id"),
        })
        .collect();
    assert_eq!(ids_first, vec![6, 2, 1, 3, 4, 5]);
}

#[test]
fn limit_offset_both_syntaxes() {
    let mut db = Database::new("LimitDB");
    db.execute_sql("CREATE TABLE nums (n INTEGER PRIMARY KEY)")
        .unwrap();
    for i in 1..=10 {
        db.execute_sql(&format!("INSERT INTO nums VALUES ({i})"))
            .unwrap();
    }

    let r1 = db
        .execute_sql("SELECT n FROM nums ORDER BY n ASC LIMIT 3 OFFSET 2")
        .unwrap();
    assert_eq!(
        r1.rows,
        vec![
            vec![Value::Integer(3)],
            vec![Value::Integer(4)],
            vec![Value::Integer(5)],
        ]
    );

    // SQLite/MySQL LIMIT offset, count syntax
    let r2 = db
        .execute_sql("SELECT n FROM nums ORDER BY n ASC LIMIT 4, 2")
        .unwrap();
    assert_eq!(
        r2.rows,
        vec![vec![Value::Integer(5)], vec![Value::Integer(6)]]
    );

    // OFFSET past end returns empty result cleanly
    let r3 = db
        .execute_sql("SELECT n FROM nums ORDER BY n ASC LIMIT 5 OFFSET 100")
        .unwrap();
    assert!(r3.rows.is_empty());

    // Invalid / negative LIMIT or OFFSET errors cleanly
    assert!(db.execute_sql("SELECT n FROM nums LIMIT -1").is_err());
    assert!(
        db.execute_sql("SELECT n FROM nums LIMIT 2 OFFSET abc")
            .is_err()
    );
}

#[test]
fn table_and_column_aliases_with_and_without_as() {
    let mut db = Database::new("AliasDB");
    db.execute_script(
        "CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT, dept TEXT);\n\
         CREATE TABLE orders (id INTEGER PRIMARY KEY, user_id INTEGER, amount REAL);\n\
         INSERT INTO users VALUES (1, 'Alice', 'Eng');\n\
         INSERT INTO users VALUES (2, 'Bob', 'Sales');\n\
         INSERT INTO orders VALUES (10, 1, 250.0);\n\
         INSERT INTO orders VALUES (11, 1, 150.0);\n\
         INSERT INTO orders VALUES (12, 2, 100.0);\n",
    )
    .unwrap();

    // With AS
    let q1 = db
        .execute_sql(
            "SELECT u.name AS user_name, o.amount AS order_total \
             FROM users AS u INNER JOIN orders AS o ON u.id = o.user_id \
             ORDER BY order_total DESC, user_name ASC",
        )
        .unwrap();
    assert_eq!(q1.columns, vec!["user_name", "order_total"]);
    assert_eq!(q1.rows.len(), 3);
    assert_eq!(q1.rows[0][0], Value::Text("Alice".into()));
    assert_eq!(q1.rows[0][1], Value::Real(250.0));

    // Without AS
    let q2 = db
        .execute_sql(
            "SELECT u.name user_name, o.amount order_amt \
             FROM users u JOIN orders o ON u.id = o.user_id \
             ORDER BY order_amt ASC LIMIT 1",
        )
        .unwrap();
    assert_eq!(q2.columns, vec!["user_name", "order_amt"]);
    assert_eq!(q2.rows[0][0], Value::Text("Bob".into()));

    // Aliases in GROUP BY + ORDER BY
    let q3 = db
        .execute_sql(
            "SELECT user_id AS uid, SUM(amount) AS total_spent \
             FROM orders GROUP BY user_id HAVING SUM(amount) > 50 \
             ORDER BY total_spent DESC",
        )
        .unwrap();
    assert_eq!(q3.columns, vec!["uid", "total_spent"]);
    assert_eq!(q3.rows.len(), 2);
    assert_eq!(q3.rows[0][0], Value::Integer(1));
    assert_eq!(q3.rows[0][1], Value::Real(400.0));

    // Single-row aggregate alias
    let q4 = db
        .execute_sql("SELECT COUNT(*) AS user_count FROM users")
        .unwrap();
    assert_eq!(q4.columns, vec!["user_count"]);
    assert_eq!(q4.rows[0][0], Value::Integer(2));
}

#[test]
fn subqueries_in_not_in_scalar_and_exists() {
    let mut db = Database::new("SubqDB");
    db.execute_script(
        "CREATE TABLE dept (id INTEGER PRIMARY KEY, name TEXT, active BOOLEAN);\n\
         CREATE TABLE emp (id INTEGER PRIMARY KEY, name TEXT, dept_id INTEGER, salary REAL);\n\
         INSERT INTO dept VALUES (1, 'Eng', true);\n\
         INSERT INTO dept VALUES (2, 'Sales', true);\n\
         INSERT INTO dept VALUES (3, 'Legacy', false);\n\
         INSERT INTO emp VALUES (10, 'Alice', 1, 150.0);\n\
         INSERT INTO emp VALUES (11, 'Bob', 2, 90.0);\n\
         INSERT INTO emp VALUES (12, 'Carol', 3, 70.0);\n\
         INSERT INTO emp VALUES (13, 'Dave', NULL, 100.0);\n",
    )
    .unwrap();

    // IN (SELECT ...)
    let in_q = db
        .execute_sql(
            "SELECT name FROM emp WHERE dept_id IN (SELECT id FROM dept WHERE active = true) ORDER BY name ASC",
        )
        .unwrap();
    assert_eq!(
        in_q.rows,
        vec![
            vec![Value::Text("Alice".into())],
            vec![Value::Text("Bob".into())],
        ]
    );

    // NOT IN (SELECT ...) — NULL dept_id returns false in SQL 3-valued logic
    let not_in_q = db
        .execute_sql(
            "SELECT name FROM emp WHERE dept_id NOT IN (SELECT id FROM dept WHERE active = true)",
        )
        .unwrap();
    assert_eq!(not_in_q.rows, vec![vec![Value::Text("Carol".into())]]);

    // Scalar equality subquery
    let max_q = db
        .execute_sql("SELECT name FROM emp WHERE salary = (SELECT MAX(salary) FROM emp)")
        .unwrap();
    assert_eq!(max_q.rows, vec![vec![Value::Text("Alice".into())]]);

    // Scalar comparison subquery
    let above_avg = db
        .execute_sql(
            "SELECT name FROM emp WHERE salary > (SELECT AVG(salary) FROM emp) ORDER BY salary DESC",
        )
        .unwrap();
    assert_eq!(above_avg.rows, vec![vec![Value::Text("Alice".into())]]);

    // EXISTS / NOT EXISTS
    let ex_yes = db
        .execute_sql("SELECT name FROM dept WHERE EXISTS (SELECT id FROM emp WHERE salary > 140)")
        .unwrap();
    assert_eq!(ex_yes.rows.len(), 3);

    let ex_no = db
        .execute_sql("SELECT name FROM dept WHERE EXISTS (SELECT id FROM emp WHERE salary > 999)")
        .unwrap();
    assert!(ex_no.rows.is_empty());

    let not_ex = db
        .execute_sql(
            "SELECT name FROM dept WHERE NOT EXISTS (SELECT id FROM emp WHERE salary > 999)",
        )
        .unwrap();
    assert_eq!(not_ex.rows.len(), 3);

    // Scalar subquery returning > 1 row must error cleanly
    assert!(
        db.execute_sql("SELECT name FROM emp WHERE salary = (SELECT salary FROM emp)")
            .is_err()
    );
}

#[test]
fn views_create_query_nested_drop_and_tx_rollback() {
    let mut db = Database::new("ViewDB");
    db.execute_script(
        "CREATE TABLE sales (id INTEGER PRIMARY KEY, region TEXT, amount REAL);\n\
         INSERT INTO sales VALUES (1, 'North', 100.0);\n\
         INSERT INTO sales VALUES (2, 'South', 50.0);\n\
         INSERT INTO sales VALUES (3, 'North', 200.0);\n\
         CREATE VIEW big_sales AS SELECT id, region, amount FROM sales WHERE amount >= 100;\n\
         CREATE VIEW IF NOT EXISTS big_sales AS SELECT id FROM sales;\n",
    )
    .unwrap();

    // Querying view with extra WHERE / ORDER BY / LIMIT
    let vq = db
        .execute_sql(
            "SELECT id, amount FROM big_sales WHERE region = 'North' ORDER BY amount DESC LIMIT 1",
        )
        .unwrap();
    assert_eq!(vq.rows, vec![vec![Value::Integer(3), Value::Real(200.0)]]);

    // Nested view on top of view
    db.execute_sql(
        "CREATE VIEW top_north AS SELECT id, amount FROM big_sales WHERE region = 'North'",
    )
    .unwrap();
    let nq = db
        .execute_sql("SELECT COUNT(*) AS cnt FROM top_north")
        .unwrap();
    assert_eq!(nq.rows[0][0], Value::Integer(2));

    // Export round-trip includes views
    let dump = db.export_sqlite_sql();
    assert!(dump.contains("CREATE VIEW"));
    let mut db2 = Database::new("CloneView");
    db2.execute_script(&dump).unwrap();
    assert_eq!(
        db2.execute_sql("SELECT * FROM big_sales")
            .unwrap()
            .rows
            .len(),
        2
    );

    // Transaction rollback restores views
    db.execute_sql("BEGIN").unwrap();
    db.execute_sql("DROP VIEW top_north").unwrap();
    assert!(db.get_view("top_north").is_none());
    db.execute_sql("ROLLBACK").unwrap();
    assert!(db.get_view("top_north").is_some());

    // DROP VIEW [IF EXISTS]
    db.execute_sql("DROP VIEW top_north").unwrap();
    assert!(db.execute_sql("DROP VIEW top_north").is_err());
    assert!(db.execute_sql("DROP VIEW IF EXISTS top_north").is_ok());

    // Cyclic view must error cleanly (no stack overflow)
    db.execute_sql("CREATE VIEW cyc_a AS SELECT * FROM cyc_b")
        .unwrap();
    db.execute_sql("CREATE VIEW cyc_b AS SELECT * FROM cyc_a")
        .unwrap();
    assert!(db.execute_sql("SELECT * FROM cyc_a").is_err());
}

#[test]
fn case_when_in_select_and_where() {
    let mut db = Database::new("CaseDB");
    db.execute_script(
        "CREATE TABLE scores (id INTEGER PRIMARY KEY, name TEXT, score INTEGER);\n\
         INSERT INTO scores VALUES (1, 'Alice', 95);\n\
         INSERT INTO scores VALUES (2, 'Bob', 75);\n\
         INSERT INTO scores VALUES (3, 'Carol', 55);\n\
         INSERT INTO scores VALUES (4, 'Dave', NULL);\n",
    )
    .unwrap();

    // Searched CASE WHEN in SELECT with alias
    let q1 = db
        .execute_sql(
            "SELECT name, \
             CASE WHEN score >= 90 THEN 'A' \
                  WHEN score >= 70 THEN 'B' \
                  WHEN score IS NULL THEN 'N/A' \
                  ELSE 'C' END AS grade \
             FROM scores ORDER BY id ASC",
        )
        .unwrap();
    assert_eq!(q1.columns, vec!["name", "grade"]);
    assert_eq!(q1.rows[0][1], Value::Text("A".into()));
    assert_eq!(q1.rows[1][1], Value::Text("B".into()));
    assert_eq!(q1.rows[2][1], Value::Text("C".into()));
    assert_eq!(q1.rows[3][1], Value::Text("N/A".into()));

    // Simple CASE (missing ELSE -> NULL)
    let q2 = db
        .execute_sql(
            "SELECT name, CASE name WHEN 'Alice' THEN 'Lead' WHEN 'Bob' THEN 'Senior' END AS role \
             FROM scores ORDER BY id ASC",
        )
        .unwrap();
    assert_eq!(q2.rows[0][1], Value::Text("Lead".into()));
    assert_eq!(q2.rows[1][1], Value::Text("Senior".into()));
    assert_eq!(q2.rows[2][1], Value::Null);

    // CASE WHEN inside WHERE comparison (with AND inside WHEN)
    let q3 = db
        .execute_sql(
            "SELECT name FROM scores \
             WHERE CASE WHEN score >= 70 AND name <> 'Bob' THEN 'keep' ELSE 'drop' END = 'keep'",
        )
        .unwrap();
    assert_eq!(q3.rows, vec![vec![Value::Text("Alice".into())]]);

    // Nested CASE in SELECT
    let q4 = db
        .execute_sql(
            "SELECT id, CASE WHEN score IS NULL THEN 'missing' \
                 ELSE CASE WHEN score >= 80 THEN 'pass_high' ELSE 'pass_low' END END AS status \
             FROM scores ORDER BY id ASC",
        )
        .unwrap();
    assert_eq!(q4.rows[0][1], Value::Text("pass_high".into()));
    assert_eq!(q4.rows[2][1], Value::Text("pass_low".into()));
    assert_eq!(q4.rows[3][1], Value::Text("missing".into()));

    // Malformed CASE must error cleanly (no panic)
    assert!(
        db.execute_sql("SELECT CASE WHEN score > 0 THEN 'ok' FROM scores")
            .is_err()
    );
    assert!(
        db.execute_sql("SELECT CASE WHEN score > 0 END FROM scores")
            .is_err()
    );
}

#[test]
fn index_acceleration_explain_and_cache_invalidation() {
    let mut db = Database::new("IdxDB");
    db.execute_script(
        "CREATE TABLE products (id INTEGER PRIMARY KEY, sku TEXT, price REAL);\n\
         CREATE INDEX idx_sku ON products (sku);\n\
         INSERT INTO products VALUES (1, 'SKU-A', 10.0);\n\
         INSERT INTO products VALUES (2, 'SKU-B', 20.0);\n\
         INSERT INTO products VALUES (3, 'SKU-A', 15.0);\n",
    )
    .unwrap();

    // EXPLAIN reports INDEX LOOKUP for indexed equality predicate
    let exp_idx = db
        .execute_sql(
            "EXPLAIN SELECT id, price FROM products WHERE sku = 'SKU-A' ORDER BY price DESC",
        )
        .unwrap();
    let scan_detail = exp_idx.rows[0][2].as_display();
    assert!(
        scan_detail.contains("INDEX LOOKUP"),
        "expected INDEX LOOKUP, got: {scan_detail}"
    );

    // EXPLAIN reports FULL TABLE SCAN for non-indexed predicate
    let exp_full = db
        .execute_sql("EXPLAIN SELECT id FROM products WHERE price > 12.0")
        .unwrap();
    let full_detail = exp_full.rows[0][2].as_display();
    assert!(
        full_detail.contains("FULL TABLE SCAN"),
        "expected FULL TABLE SCAN, got: {full_detail}"
    );

    // Indexed lookup with residual AND filter
    let res1 = db
        .execute_sql("SELECT id FROM products WHERE sku = 'SKU-A' AND price > 12.0")
        .unwrap();
    assert_eq!(res1.rows, vec![vec![Value::Integer(3)]]);

    // Verify cache stays valid after UPDATE, INSERT, DELETE, and ROLLBACK
    db.execute_sql("UPDATE products SET sku = 'SKU-C' WHERE id = 3")
        .unwrap();
    let res2 = db
        .execute_sql("SELECT id FROM products WHERE sku = 'SKU-A'")
        .unwrap();
    assert_eq!(res2.rows, vec![vec![Value::Integer(1)]]);

    db.execute_sql("INSERT INTO products VALUES (4, 'SKU-A', 99.0)")
        .unwrap();
    assert_eq!(
        db.execute_sql("SELECT id FROM products WHERE sku = 'SKU-A'")
            .unwrap()
            .rows
            .len(),
        2
    );

    db.execute_sql("DELETE FROM products WHERE id = 4").unwrap();
    assert_eq!(
        db.execute_sql("SELECT id FROM products WHERE sku = 'SKU-A'")
            .unwrap()
            .rows
            .len(),
        1
    );

    // Rollback invalidates cache cleanly
    db.execute_sql("BEGIN").unwrap();
    db.execute_sql("INSERT INTO products VALUES (5, 'SKU-A', 42.0)")
        .unwrap();
    assert_eq!(
        db.execute_sql("SELECT id FROM products WHERE sku = 'SKU-A'")
            .unwrap()
            .rows
            .len(),
        2
    );
    db.execute_sql("ROLLBACK").unwrap();
    assert_eq!(
        db.execute_sql("SELECT id FROM products WHERE sku = 'SKU-A'")
            .unwrap()
            .rows
            .len(),
        1
    );

    // Serde backwards-compatibility: JSON without `views` field still deserializes
    let mut val = serde_json::to_value(&db).unwrap();
    val.as_object_mut().unwrap().remove("views");
    let mut restored: Database = serde_json::from_value(val).unwrap();
    assert!(restored.views.is_empty());
    assert_eq!(
        restored
            .execute_sql("SELECT id FROM products WHERE sku = 'SKU-A'")
            .unwrap()
            .rows
            .len(),
        1
    );
}

#[test]
fn stress_test_10000_rows_full_feature_matrix() {
    let mut db = Database::new("StressDB");
    db.execute_script(
        "CREATE TABLE departments (id INTEGER PRIMARY KEY, name TEXT NOT NULL);\n\
         CREATE TABLE employees (id INTEGER PRIMARY KEY, name TEXT NOT NULL, dept_id INTEGER REFERENCES departments(id), salary REAL, active BOOLEAN);\n\
         CREATE INDEX idx_emp_dept ON employees (dept_id);\n\
         INSERT INTO departments VALUES (1, 'Eng');\n\
         INSERT INTO departments VALUES (2, 'Sales');\n\
         INSERT INTO departments VALUES (3, 'Ops');\n\
         INSERT INTO departments VALUES (4, 'Design');\n",
    )
    .unwrap();

    // Insert 10,000 rows directly via insert_row (exercises O(1) index-backed PK/FK checks).
    for i in 1..=10_000i64 {
        let dept_id = (i % 4) + 1;
        let salary = 50_000.0 + ((i % 200) as f64) * 500.0;
        let active = i % 10 != 0;
        db.insert_row(
            "employees",
            vec![
                Value::Integer(i),
                Value::Text(format!("emp_{i}")),
                Value::Integer(dept_id),
                Value::Real(salary),
                Value::Boolean(active),
            ],
        )
        .unwrap();
    }
    assert_eq!(db.get_table("employees").unwrap().rows.len(), 10_000);

    // 1. Indexed equality lookup + EXPLAIN verification
    let exp = db
        .execute_sql("EXPLAIN SELECT id, salary FROM employees WHERE dept_id = 1")
        .unwrap();
    assert!(exp.rows[0][2].as_display().contains("INDEX LOOKUP"));

    let dept1 = db
        .execute_sql("SELECT id FROM employees WHERE dept_id = 1")
        .unwrap();
    assert_eq!(dept1.rows.len(), 2_500);

    // 2. Multi-column ORDER BY + LIMIT / OFFSET
    let page = db
        .execute_sql(
            "SELECT id, dept_id, salary FROM employees \
             ORDER BY dept_id ASC, salary DESC, id ASC \
             LIMIT 10 OFFSET 5",
        )
        .unwrap();
    assert_eq!(page.rows.len(), 10);
    assert_eq!(page.rows[0][1], Value::Integer(1));

    // 3. GROUP BY + HAVING + alias
    let grp = db
        .execute_sql(
            "SELECT dept_id AS did, COUNT(*) AS cnt, AVG(salary) AS avg_sal \
             FROM employees GROUP BY dept_id HAVING COUNT(*) = 2500 ORDER BY did ASC",
        )
        .unwrap();
    assert_eq!(grp.rows.len(), 4);
    assert_eq!(grp.columns, vec!["did", "cnt", "avg_sal"]);

    // 4. INNER JOIN with aliases
    let joined = db
        .execute_sql(
            "SELECT e.name AS emp_name, d.name AS dept_name \
             FROM employees AS e INNER JOIN departments AS d ON e.dept_id = d.id \
             ORDER BY e.id ASC LIMIT 3",
        )
        .unwrap();
    assert_eq!(joined.rows.len(), 3);
    assert_eq!(joined.rows[0][0], Value::Text("emp_1".into()));
    assert_eq!(joined.rows[0][1], Value::Text("Sales".into()));

    // 5. View query
    db.execute_sql(
        "CREATE VIEW high_earners AS SELECT id, dept_id, salary FROM employees WHERE salary >= 145000",
    )
    .unwrap();
    let view_res = db
        .execute_sql("SELECT COUNT(*) AS cnt FROM high_earners")
        .unwrap();
    // salary = 50000 + (i % 200) * 500 >= 145000 => (i % 200) >= 190 => 10 values per 200 => 500 rows
    assert_eq!(view_res.rows[0][0], Value::Integer(500));

    // 6. Subquery (IN + scalar MAX)
    let sub_in = db
        .execute_sql(
            "SELECT COUNT(*) AS cnt FROM employees WHERE dept_id IN (SELECT id FROM departments WHERE name = 'Eng')",
        )
        .unwrap();
    assert_eq!(sub_in.rows[0][0], Value::Integer(2_500));

    let sub_max = db
        .execute_sql("SELECT COUNT(*) AS cnt FROM employees WHERE salary = (SELECT MAX(salary) FROM employees)")
        .unwrap();
    // max is 50000 + 199 * 500 = 149500 => 1 value per 200 => 50 rows
    assert_eq!(sub_max.rows[0][0], Value::Integer(50));

    // 7. CASE WHEN projection over view
    let case_res = db
        .execute_sql(
            "SELECT id, CASE WHEN salary >= 148000 THEN 'Top' ELSE 'High' END AS tier \
             FROM high_earners ORDER BY salary DESC, id ASC LIMIT 5",
        )
        .unwrap();
    assert_eq!(case_res.rows.len(), 5);
    assert_eq!(case_res.rows[0][1], Value::Text("Top".into()));
}
