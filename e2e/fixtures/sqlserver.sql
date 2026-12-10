-- The SQL Server demo database for the "sqlserver" stage. e2e/run.sh creates `puricat_e2e`
-- and a login of its own (a reader of this database only) before it loads this.
USE puricat_e2e
GO
CREATE SCHEMA sales
GO
CREATE TABLE sales.orders (
  id int IDENTITY(1,1) PRIMARY KEY,
  code varchar(20) NOT NULL,
  customer nvarchar(100) NOT NULL,
  placed datetime2(0) NOT NULL,
  total decimal(12,2) NOT NULL,
  paid bit NOT NULL DEFAULT 0,
  note nvarchar(max) NULL
)
GO
CREATE VIEW sales.big_orders AS SELECT id, code, total FROM sales.orders WHERE total >= 1000
GO
-- The second note is longer than a page shows (1,802 characters).
INSERT INTO sales.orders (code, customer, placed, total, paid, note) VALUES
  ('SO-20001', N'สมชาย ใจดี', '2026-12-01T09:30:00', 1250.00, 1, NULL),
  ('SO-20002', N'山田 花子', '2026-12-02T14:05:00', 380.50, 0, REPLICATE(CONVERT(nvarchar(max), N'หมายเหตุยาว '), 150) + N'จบ'),
  ('SO-20003', N'Ana García', '2026-12-03T18:45:00', 2999.99, 1, N'Gift wrap')
GO
