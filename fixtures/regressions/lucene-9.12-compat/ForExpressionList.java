public class ForExpressionList {
    public static void main(String[] args) {
        int i = 0;
        int j = 0;
        int sum = 0;
        for (i = 0, j = 0; i < 4; i++, j += 2) {
            sum += i + j;
        }
        System.out.println(sum);
    }
}
